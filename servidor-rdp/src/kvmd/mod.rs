//! Cliente do kvmd: login, websocket de teclado e mouse e digitação de texto.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::Context as _;
use ironrdp_server::{KeyboardEvent, MouseEvent, RdpServerInputHandler};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::comum::{Dimensoes, EstadoVideo};

mod conversor;
mod http;
mod sessao;
mod teclado;
mod teclas;

use conversor::Evento;
pub use teclado::Teclado;

#[derive(Debug, Clone)]
pub struct OpcoesEntrada {
    /// Unidades de rolagem HID por clique da roda.
    pub rolagem: u8,
    /// Taxa do H.264 pedida ao kvmd, em kbit/s; `0` não altera.
    pub bitrate: u32,
    /// `zero_delay` do streamer, pedido ao abrir a sessão. Mudar o valor faz o
    /// kvmd reiniciar o streamer.
    pub zero_delay: bool,
    /// Layout do computador controlado.
    pub teclado: Teclado,
    /// Usa o layout que o cliente RDP informar; `teclado` vale quando ele não
    /// informar um conhecido.
    pub teclado_auto: bool,
    /// O Ctrl+V digita o texto do cliente quando a última cópia foi feita lá.
    pub colar_ctrl_v: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResultadoLogin {
    Aceito,
    Recusado,
    DoisPassos,
    Bloqueado { segundos: u64 },
}

type Acao = Arc<dyn Fn() + Send + Sync>;
/// Há quanto tempo o cliente RDP não dá sinal; `None` se não se sabe.
type Sinal = Arc<dyn Fn() -> Option<Duration> + Send + Sync>;

/// Sem socket, apenas registra os eventos (modo de teste sem kvmd).
#[derive(Clone)]
pub struct Kvmd {
    interno: Arc<Interno>,
}

struct Interno {
    socket: Option<PathBuf>,
    tela: Dimensoes,
    opcoes: OpcoesEntrada,
    /// Layout em uso na conexão atual.
    teclado: Mutex<Teclado>,
    /// A última cópia conhecida foi um texto no cliente.
    copia_do_cliente: Arc<AtomicBool>,
    /// Há uma colagem pedida ou sendo digitada.
    colando: Arc<AtomicBool>,
    atual: Mutex<Option<Ativa>>,
    /// Tarefa mandada encerrar que talvez ainda esteja soltando as teclas.
    saindo: Mutex<Option<JoinHandle<()>>>,
    proxima: AtomicU64,
    colar: Mutex<Option<Acao>>,
    quedas: Mutex<Vec<Acao>>,
    sinal: Mutex<Option<Sinal>>,
    video: EstadoVideo,
    abertura: Mutex<Option<Acao>>,
}

struct Ativa {
    id: u64,
    eventos: mpsc::UnboundedSender<Evento>,
    token: watch::Receiver<Option<String>>,
    /// Soltar este emissor manda a tarefa encerrar.
    parar: oneshot::Sender<()>,
    tarefa: JoinHandle<()>,
}

/// Um pânico com o cadeado preso não deve impedir as próximas sessões.
fn travar<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Um pânico na tarefa de entrada conta como queda: sem ela a tela continua,
/// mas teclado e mouse não respondem.
struct VigiaPanico {
    kvmd: Kvmd,
    id: u64,
}

impl Drop for VigiaPanico {
    fn drop(&mut self) {
        if std::thread::panicking() {
            warn!("a tarefa de entrada entrou em pânico");
            self.kvmd.avisar_queda(self.id);
        }
    }
}

enum Login {
    Aberta(Box<sessao::Aberta>),
    Negado(ResultadoLogin),
}

impl Kvmd {
    pub fn novo(socket: Option<PathBuf>, tela: Dimensoes, opcoes: OpcoesEntrada) -> Self {
        let interno = Interno {
            teclado: Mutex::new(opcoes.teclado),
            copia_do_cliente: Arc::default(),
            colando: Arc::default(),
            socket,
            tela,
            opcoes,
            atual: Mutex::default(),
            saindo: Mutex::default(),
            proxima: AtomicU64::new(1),
            colar: Mutex::default(),
            quedas: Mutex::default(),
            sinal: Mutex::default(),
            video: EstadoVideo::default(),
            abertura: Mutex::default(),
        };
        Self {
            interno: Arc::new(interno),
        }
    }

    /// Faz login e abre a sessão de websocket (`/ws?stream=1`), que também
    /// mantém o streamer ligado. Substitui uma sessão anterior.
    pub async fn entrar(
        &self,
        usuario: &str,
        senha: &str,
        ip: IpAddr,
    ) -> anyhow::Result<ResultadoLogin> {
        self.sair().await;
        let Some(socket) = self.socket() else {
            self.iniciar(sessao::registrar);
            return Ok(ResultadoLogin::Aceito);
        };
        match abrir(socket, usuario.to_owned(), senha.to_owned(), ip).await? {
            Login::Aberta(aberta) => {
                self.iniciar(|kvmd, pontas| sessao::conduzir(kvmd, *aberta, pontas));
                Ok(ResultadoLogin::Aceito)
            }
            Login::Negado(resultado) => Ok(resultado),
        }
    }

    /// Como [`Self::entrar`], mas sem esperar: a entrada recebida enquanto o
    /// login corre fica na fila. Se falhar, conta como queda do kvmd.
    /// Precisa ser chamado dentro do runtime do tokio.
    pub fn entrar_em_segundo_plano(&self, usuario: String, senha: String, ip: IpAddr) {
        self.encerrar();
        match self.socket() {
            None => self.iniciar(sessao::registrar),
            Some(socket) => self.iniciar(|kvmd, mut pontas| async move {
                let login = tokio::select! {
                    biased;
                    _ = &mut pontas.parar => return,
                    login = abrir(socket, usuario, senha, ip) => login,
                };
                match login {
                    Ok(Login::Aberta(aberta)) => sessao::conduzir(kvmd, *aberta, pontas).await,
                    Ok(Login::Negado(resultado)) => {
                        warn!(?resultado, "o kvmd recusou a credencial configurada");
                        kvmd.avisar_queda(pontas.id);
                    }
                    Err(erro) => {
                        warn!(erro = %format_args!("{erro:#}"), "sem sessão no kvmd");
                        kvmd.avisar_queda(pontas.id);
                    }
                }
            }),
        }
    }

    fn iniciar<F>(&self, tarefa: impl FnOnce(Kvmd, sessao::Pontas) -> F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let id = self.interno.proxima.fetch_add(1, Ordering::Relaxed);
        let (eventos, receptor) = mpsc::unbounded_channel();
        let (parar, parada) = oneshot::channel();
        let (publicar, token) = watch::channel(None);
        let pontas = sessao::Pontas {
            id,
            eventos: receptor,
            parar: parada,
            token: publicar,
        };
        // O cadeado fica preso até a sessão estar registrada, para uma queda
        // imediata não passar despercebida.
        let mut atual = travar(&self.interno.atual);
        let tarefa = tarefa(self.clone(), pontas);
        let vigia = VigiaPanico {
            kvmd: self.clone(),
            id,
        };
        let anterior = travar(&self.interno.saindo).take();
        let tarefa = tokio::spawn(async move {
            let _vigia = vigia;
            // A sessão anterior solta as teclas e faz o logout antes: o logout
            // no kvmd encerra todos os logins do usuário, até um mais novo.
            if let Some(anterior) = anterior {
                esperar(anterior).await;
            }
            tarefa.await;
        });
        *atual = Some(Ativa {
            id,
            eventos,
            token,
            parar,
            tarefa,
        });
        drop(atual);
        let abertura = travar(&self.interno.abertura).clone();
        if let Some(abertura) = abertura {
            abertura();
        }
    }

    /// Manda a sessão atual encerrar sem esperar por ela. A próxima só começa
    /// depois que esta terminar.
    pub fn encerrar(&self) {
        let ativa = travar(&self.interno.atual).take();
        if let Some(Ativa { parar, tarefa, .. }) = ativa {
            drop(parar);
            *travar(&self.interno.saindo) = Some(tarefa);
        }
    }

    /// Solta teclas e botões, fecha o websocket e encerra o login.
    pub async fn sair(&self) {
        self.encerrar();
        let saindo = travar(&self.interno.saindo).take();
        if let Some(tarefa) = saindo {
            esperar(tarefa).await;
        }
    }

    pub fn entrada(&self) -> EntradaKvmd {
        EntradaKvmd { kvmd: self.clone() }
    }

    /// Digita um texto no computador controlado (`/hid/print`). Encerrar a
    /// sessão interrompe a digitação.
    pub async fn digitar(&self, texto: &str) -> anyhow::Result<()> {
        let Some(socket) = self.socket() else {
            debug!(bytes = texto.len(), "digitação ignorada: sem kvmd");
            return Ok(());
        };
        let mut token = travar(&self.interno.atual)
            .as_ref()
            .map(|a| a.token.clone())
            .context("sem sessão no kvmd")?;
        let valor = token
            .wait_for(Option::is_some)
            .await
            .context("sessão encerrada")?
            .clone()
            .context("sem token")?;
        let texto = texto.replace("\r\n", "\n");
        tokio::select! {
            resultado = self.digitar_trechos(&socket, &valor, &texto) => resultado,
            () = async { while token.changed().await.is_ok() {} } => anyhow::bail!("sessão encerrada"),
        }
    }

    /// Digita pelo `/hid/print`, em ordem com os caracteres que só saem certos
    /// como teclas (ver [`Teclado::por_teclas`]).
    async fn digitar_trechos(
        &self,
        socket: &std::path::Path,
        token: &str,
        mut resto: &str,
    ) -> anyhow::Result<()> {
        let teclado = self.teclado();
        // O Comet não tem o keymap com AltGr: o que só ele digita vai como teclas.
        let mut sem_altgr = false;
        loop {
            let por_teclas = |c| teclado.por_teclas(c) || (sem_altgr && teclado.so_no_altgr(c));
            let corte = resto.find(por_teclas).unwrap_or(resto.len());
            let (trecho, depois) = resto.split_at(corte);
            if !trecho.is_empty()
                && let Err(erro) = http::digitar(socket, token, trecho.to_owned(), teclado).await
            {
                let com_altgr = trecho.contains(|c| teclado.so_no_altgr(c));
                if sem_altgr || !com_altgr || !http::keymap_recusado(&erro) {
                    return Err(erro);
                }
                warn!(%erro, "sem o keymap com AltGr: repetindo sem ele");
                sem_altgr = true;
                continue;
            }
            let mut depois = depois.chars();
            let Some(caractere) = depois.next() else {
                return Ok(());
            };
            self.entrada().enfileirar(Evento::Caractere(caractere));
            // O trecho seguinte vai por HTTP: não pode passar à frente.
            tokio::time::sleep(sessao::ANTES_DE_COLAR).await;
            resto = depois.as_str();
        }
    }

    /// O que a sessão de vídeo precisa saber do kvmd, e o que pede a ele.
    pub fn estado_video(&self) -> EstadoVideo {
        self.interno.video.clone()
    }

    /// Chamado a cada sessão aberta, ou seja, depois de um login aceito.
    pub fn ao_abrir(&self, acao: Arc<dyn Fn() + Send + Sync>) {
        *travar(&self.interno.abertura) = Some(acao);
    }

    /// Chamado quando o atalho de colar é pressionado.
    pub fn ao_pedir_colagem(&self, acao: Arc<dyn Fn() + Send + Sync>) {
        *travar(&self.interno.colar) = Some(acao);
    }

    /// Registra quem precisa saber que a sessão no kvmd se perdeu sozinha (o
    /// kvmd caiu, reiniciou ou recusou o login em segundo plano). A sessão RDP
    /// deve ser encerrada.
    pub fn ao_cair(&self, acao: Arc<dyn Fn() + Send + Sync>) {
        travar(&self.interno.quedas).push(acao);
    }

    /// Define como medir o enlace com o cliente da conexão atual. Com algo
    /// apertado e o cliente sem dar sinal, teclas e botões são soltos.
    pub fn observar_enlace(&self, sinal: Arc<dyn Fn() -> Option<Duration> + Send + Sync>) {
        *travar(&self.interno.sinal) = Some(sinal);
    }

    pub(crate) fn silencio(&self) -> Option<Duration> {
        let sinal = travar(&self.interno.sinal).clone();
        sinal.and_then(|sinal| sinal())
    }

    fn avisar_queda(&self, id: u64) {
        {
            let mut atual = travar(&self.interno.atual);
            if atual.as_ref().is_none_or(|a| a.id != id) {
                return;
            }
            atual.take();
        }
        info!("encerrando a sessão RDP por falta do kvmd");
        let acoes = travar(&self.interno.quedas).clone();
        for acao in acoes {
            acao();
        }
    }

    /// Só a sessão atual cola: uma substituída não pode digitar na seguinte.
    fn colar(&self, id: u64) {
        if travar(&self.interno.atual)
            .as_ref()
            .is_none_or(|a| a.id != id)
        {
            return;
        }
        let acao = travar(&self.interno.colar).clone();
        if let Some(acao) = acao {
            acao();
        }
    }

    fn socket(&self) -> Option<PathBuf> {
        self.interno.socket.clone()
    }

    /// Escolhe o layout da conexão a partir do informado pelo cliente.
    pub(crate) fn layout_do_cliente(&self, layout: u32) {
        let opcoes = &self.interno.opcoes;
        let escolhido = opcoes
            .teclado_auto
            .then(|| Teclado::do_cliente(layout))
            .flatten()
            .unwrap_or(opcoes.teclado);
        *travar(&self.interno.teclado) = escolhido;
        info!(
            cliente = format_args!("{layout:#010x}"),
            usado = ?escolhido,
            "layout de teclado"
        );
    }

    fn teclado(&self) -> Teclado {
        *travar(&self.interno.teclado)
    }

    /// Avisa se a cópia mais recente é um texto do cliente.
    pub(crate) fn marcar_copia_do_cliente(&self, do_cliente: bool) {
        self.interno
            .copia_do_cliente
            .store(do_cliente, Ordering::Relaxed);
    }

    /// A colagem acabou, foi cancelada ou não tinha o que digitar.
    pub(crate) fn fim_da_colagem(&self) {
        self.interno.colando.store(false, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn copia_e_do_cliente(&self) -> bool {
        self.interno.copia_do_cliente.load(Ordering::Relaxed)
    }

    fn tela(&self) -> (u16, u16) {
        self.interno.tela.obter()
    }

    fn opcoes(&self) -> &OpcoesEntrada {
        &self.interno.opcoes
    }
}

async fn esperar(tarefa: JoinHandle<()>) {
    if tokio::time::timeout(Duration::from_secs(12), tarefa)
        .await
        .is_err()
    {
        warn!("a sessão no kvmd demorou a encerrar");
    }
}

async fn abrir(
    socket: PathBuf,
    usuario: String,
    senha: String,
    ip: IpAddr,
) -> anyhow::Result<Login> {
    let token = match http::entrar(&socket, &usuario, &senha, ip).await? {
        http::Autenticacao::Token(token) => token,
        http::Autenticacao::Recusado => return Ok(Login::Negado(ResultadoLogin::Recusado)),
        http::Autenticacao::DoisPassos => {
            warn!("o kvmd exige aprovação em dois passos, que o serviço não atende");
            return Ok(Login::Negado(ResultadoLogin::DoisPassos));
        }
        http::Autenticacao::Bloqueado { segundos } => {
            return Ok(Login::Negado(ResultadoLogin::Bloqueado { segundos }));
        }
    };
    match http::abrir_canal(&socket, &token).await {
        Ok(canal) => Ok(Login::Aberta(Box::new(sessao::Aberta { canal, token }))),
        Err(erro) => {
            let _ = http::sair(&socket, &token).await;
            Err(erro)
        }
    }
}

pub struct EntradaKvmd {
    kvmd: Kvmd,
}

impl EntradaKvmd {
    fn enfileirar(&self, evento: Evento) {
        if let Some(ativa) = travar(&self.kvmd.interno.atual).as_ref() {
            let _ = ativa.eventos.send(evento);
        }
    }
}

impl RdpServerInputHandler for EntradaKvmd {
    fn keyboard(&mut self, evento: KeyboardEvent) {
        self.enfileirar(Evento::Teclado(evento));
    }

    fn mouse(&mut self, evento: MouseEvent) {
        self.enfileirar(Evento::Rato(evento));
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn layout_do_cliente_so_vale_no_modo_automatico() {
        let novo = |teclado_auto| {
            let opcoes = OpcoesEntrada {
                rolagem: 4,
                bitrate: 0,
                zero_delay: true,
                teclado: Teclado::UsInternacional,
                teclado_auto,
                colar_ctrl_v: false,
            };
            Kvmd::novo(None, Dimensoes::nova(1920, 1080), opcoes)
        };
        let auto = novo(true);
        auto.layout_do_cliente(0x0000_0416);
        assert_eq!(auto.teclado(), Teclado::Abnt2);
        // Cada conexão escolhe de novo; um desconhecido volta ao configurado.
        auto.layout_do_cliente(0x0000_040c);
        assert_eq!(auto.teclado(), Teclado::UsInternacional);
        auto.layout_do_cliente(0x0002_0409);
        assert_eq!(auto.teclado(), Teclado::UsInternacional);
        let fixo = novo(false);
        fixo.layout_do_cliente(0x0000_0416);
        assert_eq!(fixo.teclado(), Teclado::UsInternacional);
    }

    #[tokio::test]
    async fn panico_na_entrada_derruba_a_sessao() {
        let opcoes = OpcoesEntrada {
            rolagem: 4,
            bitrate: 0,
            zero_delay: true,
            teclado: Default::default(),
            teclado_auto: false,
            colar_ctrl_v: false,
        };
        let kvmd = Kvmd::novo(None, Dimensoes::nova(1920, 1080), opcoes);
        let quedas = Arc::new(AtomicU64::new(0));
        let contador = Arc::clone(&quedas);
        kvmd.ao_cair(Arc::new(move || {
            contador.fetch_add(1, Ordering::Relaxed);
        }));
        kvmd.iniciar(|_, _pontas| async { panic!("de propósito") });
        tokio::time::timeout(Duration::from_secs(3), async {
            while quedas.load(Ordering::Relaxed) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a queda não foi avisada");
        assert!(travar(&kvmd.interno.atual).is_none());
    }
}
