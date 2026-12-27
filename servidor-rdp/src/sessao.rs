//! Liga a fonte de vídeo ao canal gráfico do RDP (MS-RDPEGFX, AVC420).

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use ironrdp_egfx::annex_b::{AccessUnit, ParameterSets};
use ironrdp_egfx::pdu::{Avc420Region, CapabilitiesAdvertisePdu, CapabilitySet};
use ironrdp_egfx::server::GraphicsPipelineHandler;
use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};
use ironrdp_server::{
    DesktopSize, DisplayContext, DisplayUpdate, EgfxServerMessage, GfxContext, GfxServerFactory,
    GfxServerHandle, RdpServerDisplay, RdpServerDisplayUpdates, ServerEvent, ServerEventSender,
    ServerResult,
};
use tokio::sync::Notify;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::comum::{Dimensoes, EstadoVideo};
use crate::taxa::Adaptacao;
use crate::trafego::Trafego;
use crate::video::{FluxoVideo, FonteVideo, Quadro, aviso};

/// Janela mínima de quadros sem confirmação (cerca de 100 ms a 60 fps).
const EM_VOO: u32 = 6;
/// Teto da janela: 60 fps com pouco mais de 350 ms de ida e volta.
const EM_VOO_MAXIMO: u32 = 30;
/// Teto em bytes da janela, acima do mínimo.
const BYTES_EM_VOO: usize = 1536 * 1024;
/// Taxa da fonte usada para dimensionar a janela.
const FPS_ALVO: f32 = 60.0;
/// Espera máxima de um quadro na fila antes de desistir e ressincronizar.
const IDADE_MAXIMA: Duration = Duration::from_millis(500);
/// Um IDR já pedido vale mais: descartá-lo só leva a pedir outro.
const IDADE_MAXIMA_IDR: Duration = Duration::from_secs(2);
/// Só protege a memória, caso a fonte dispare.
const FILA_MAXIMA: usize = 120;
/// Sem confirmação por este tempo, o cliente é considerado morto.
const SEM_RESPOSTA: Duration = Duration::from_secs(10);
/// Intervalo entre os resumos no log.
const RESUMO: Duration = Duration::from_secs(30);
/// Silêncio da fonte que merece aviso.
const FONTE_PARADA: Duration = Duration::from_secs(5);
/// Sem quadros por este tempo, com o kvmd dizendo que não há sinal, entra o aviso.
const ANTES_DO_AVISO: Duration = Duration::from_secs(3);

type Remetente = Arc<Mutex<Option<UnboundedSender<ServerEvent>>>>;

pub struct Grafico {
    remetente: Remetente,
    /// Acorda o envio quando o cliente confirma um quadro.
    confirmado: Arc<Notify>,
}

impl ServerEventSender for Grafico {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        *self.remetente.lock().unwrap() = Some(sender);
    }
}

impl GfxServerFactory for Grafico {
    fn build_gfx_handler(&self, _ctx: GfxContext) -> Box<dyn GraphicsPipelineHandler> {
        Box::new(Negociacao {
            confirmado: Arc::clone(&self.confirmado),
        })
    }
}

#[derive(Default)]
struct Negociacao {
    confirmado: Arc<Notify>,
}

impl GraphicsPipelineHandler for Negociacao {
    fn capabilities_advertise(&mut self, pdu: &CapabilitiesAdvertisePdu) {
        debug!(?pdu, "capacidades anunciadas pelo cliente");
    }

    fn on_ready(&mut self, negociadas: &CapabilitySet) {
        info!(?negociadas, "canal gráfico pronto");
    }

    fn max_frames_in_flight(&self) -> u32 {
        EM_VOO
    }

    fn on_frame_ack(&mut self, _quadro: u32, _fila: u32, _decodificados: u32) {
        // Chamado com o cadeado do canal gráfico preso: só avisar.
        self.confirmado.notify_one();
    }
}

/// O que a sessão de vídeo faz além de repassar os quadros.
#[derive(Clone, Default)]
pub struct OpcoesVideo {
    /// Teto do bitrate adaptativo, em kbit/s; `0`: taxa fixa.
    pub taxa_maxima: u32,
    /// Mostra um aviso quando não há sinal de vídeo.
    pub aviso_sem_sinal: bool,
    pub estado: EstadoVideo,
}

pub struct Tela {
    remetente: Remetente,
    /// Um só para todas as conexões: há uma sessão por vez.
    confirmado: Arc<Notify>,
    fonte: Arc<dyn FonteVideo>,
    dimensoes: Dimensoes,
    ocultar_ponteiro: bool,
    opcoes: OpcoesVideo,
}

impl Tela {
    pub fn opcoes(&mut self, opcoes: OpcoesVideo) {
        self.opcoes = opcoes;
    }
}

pub fn criar_video(
    fonte: Arc<dyn FonteVideo>,
    dimensoes: Dimensoes,
    ocultar_ponteiro: bool,
) -> (Grafico, Tela) {
    let remetente = Remetente::default();
    let confirmado = Arc::<Notify>::default();
    let grafico = Grafico {
        remetente: Arc::clone(&remetente),
        confirmado: Arc::clone(&confirmado),
    };
    let tela = Tela {
        remetente,
        confirmado,
        fonte,
        dimensoes,
        ocultar_ponteiro,
        opcoes: OpcoesVideo::default(),
    };
    (grafico, tela)
}

#[async_trait::async_trait]
impl RdpServerDisplay for Tela {
    async fn size(&mut self) -> DesktopSize {
        let (width, height) = self.dimensoes.obter();
        DesktopSize { width, height }
    }

    async fn updates(
        &mut self,
        ctx: DisplayContext,
    ) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        let mut tarefa = None;
        if let Some(grafico) = ctx.gfx_handle.clone() {
            match self.fonte.abrir() {
                Ok(fluxo) => {
                    let enlace = self.opcoes.estado.enlace.lock();
                    let envio = Envio {
                        enlace: enlace.unwrap_or_else(|e| e.into_inner()).clone(),
                        grafico,
                        remetente: Arc::clone(&self.remetente),
                        dimensoes: self.dimensoes.clone(),
                        suprimido: Arc::clone(&ctx.display_suppressed),
                        confirmado: Arc::clone(&self.confirmado),
                        opcoes: self.opcoes.clone(),
                    };
                    info!("vídeo iniciado");
                    tarefa = Some((tokio::spawn(envio.transmitir(fluxo)), Instant::now()));
                }
                Err(erro) => warn!(%erro, "vídeo indisponível"),
            }
        } else {
            warn!("cliente sem canal gráfico: não há imagem para enviar");
        }
        Ok(Box::new(Atualizacoes {
            tarefa,
            ocultar_ponteiro: self.ocultar_ponteiro,
        }))
    }
}

/// O vídeo vai pelo canal gráfico; aqui só se oculta o ponteiro do cliente.
struct Atualizacoes {
    /// A tarefa de envio e o início dela.
    tarefa: Option<(JoinHandle<()>, Instant)>,
    ocultar_ponteiro: bool,
}

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Atualizacoes {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        if std::mem::take(&mut self.ocultar_ponteiro) {
            return Ok(Some(DisplayUpdate::HidePointer));
        }
        std::future::pending().await
    }
}

impl Drop for Atualizacoes {
    fn drop(&mut self) {
        if let Some((tarefa, inicio)) = &self.tarefa {
            info!(segundos = inicio.elapsed().as_secs(), "vídeo encerrado");
            tarefa.abort();
        }
    }
}

/// Contadores de um intervalo do resumo.
struct Medidor {
    desde: Instant,
    quadros: u64,
    bytes: u64,
    idrs: u64,
    fila_maxima: usize,
    /// Total de descartes no começo do intervalo.
    descartados_antes: u64,
    ultimo_quadro: Instant,
    parada_avisada: bool,
}

#[derive(Debug, PartialEq)]
struct Resumo {
    fps: f64,
    kbps: f64,
    idrs: u64,
    fila_maxima: usize,
    descartados: u64,
}

impl Medidor {
    fn novo(agora: Instant) -> Self {
        Self {
            desde: agora,
            quadros: 0,
            bytes: 0,
            idrs: 0,
            fila_maxima: 0,
            descartados_antes: 0,
            ultimo_quadro: agora,
            parada_avisada: false,
        }
    }

    fn enviado(&mut self, bytes: usize, idr: bool) {
        self.quadros += 1;
        self.bytes += bytes as u64;
        self.idrs += u64::from(idr);
    }

    /// Um quadro chegou da fonte. Devolve a duração do silêncio, se tinha sido avisado.
    fn recebido(&mut self, agora: Instant) -> Option<Duration> {
        let silencio = agora.saturating_duration_since(self.ultimo_quadro);
        self.ultimo_quadro = agora;
        std::mem::take(&mut self.parada_avisada).then_some(silencio)
    }

    /// Há quanto tempo a fonte está parada, na primeira vez que passa do limite.
    fn parada(&mut self, agora: Instant) -> Option<Duration> {
        let silencio = agora.saturating_duration_since(self.ultimo_quadro);
        if self.parada_avisada || silencio < FONTE_PARADA {
            return None;
        }
        self.parada_avisada = true;
        Some(silencio)
    }

    /// Fecha o intervalo, se já deu o tempo, e começa outro.
    fn resumir(&mut self, agora: Instant, descartados: u64) -> Option<Resumo> {
        let decorrido = agora.saturating_duration_since(self.desde);
        if decorrido < RESUMO {
            return None;
        }
        let segundos = decorrido.as_secs_f64();
        let resumo = Resumo {
            fps: self.quadros as f64 / segundos,
            kbps: self.bytes as f64 * 8.0 / 1000.0 / segundos,
            idrs: self.idrs,
            fila_maxima: self.fila_maxima,
            descartados: descartados - self.descartados_antes,
        };
        *self = Self {
            descartados_antes: descartados,
            ultimo_quadro: self.ultimo_quadro,
            parada_avisada: self.parada_avisada,
            ..Self::novo(agora)
        };
        Some(resumo)
    }
}

/// Um pânico na tarefa de vídeo não pode deixar a sessão aberta e congelada.
struct VigiaPanico {
    remetente: Remetente,
    grafico: GfxServerHandle,
}

impl Drop for VigiaPanico {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        // O IronRDP ainda usa o cadeado até desconectar: envenenado, derrubaria o servidor.
        self.grafico.clear_poison();
        warn!("a tarefa de vídeo entrou em pânico: desconectando o cliente");
        let erro =
            ErrorInfo::ProtocolIndependentCode(ProtocolIndependentCode::RpcInitiatedDisconnect);
        let remetente = self.remetente.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(remetente) = remetente.as_ref() {
            let _ = remetente.send(ServerEvent::Disconnect(erro));
        }
    }
}

struct Envio {
    grafico: GfxServerHandle,
    remetente: Remetente,
    dimensoes: Dimensoes,
    suprimido: Arc<std::sync::atomic::AtomicBool>,
    confirmado: Arc<Notify>,
    opcoes: OpcoesVideo,
    /// O enlace com o cliente desta sessão.
    enlace: Weak<Trafego>,
}

/// Quanto pode estar a caminho: o suficiente para não parar a 60 fps enquanto
/// a confirmação vai e volta.
///
/// Usa o menor RTT da sessão, que não cresce com a fila que a própria janela
/// cria num link saturado. Se o caminho ficar mais lento no meio da sessão, a
/// janela continua pequena, como se o RTT fosse o antigo.
#[derive(Default)]
struct Janela {
    rtt_minimo: Option<Duration>,
    /// Tamanho dos últimos envios, o mais novo no fim.
    tamanhos: VecDeque<usize>,
}

impl Janela {
    fn observar(&mut self, rtt: Duration) {
        self.rtt_minimo = Some(self.rtt_minimo.map_or(rtt, |m| m.min(rtt)));
    }

    fn quadros(&self) -> u32 {
        let Some(rtt) = self.rtt_minimo else {
            return EM_VOO;
        };
        // Um quarto de folga para a variação, mais dois.
        let quadros = (rtt.as_secs_f32() * FPS_ALVO * 1.25).ceil() as u32 + 2;
        quadros.clamp(EM_VOO, EM_VOO_MAXIMO)
    }

    fn enviado(&mut self, bytes: usize) {
        if self.tamanhos.len() == EM_VOO_MAXIMO as usize {
            self.tamanhos.pop_front();
        }
        self.tamanhos.push_back(bytes);
    }

    /// Cabe mais um, com `em_voo` quadros sem confirmação? A confirmação chega
    /// em ordem, então eles são os últimos enviados.
    fn cabe(&self, em_voo: u32) -> bool {
        em_voo < EM_VOO
            || (em_voo < self.quadros()
                && self
                    .tamanhos
                    .iter()
                    .rev()
                    .take(em_voo as usize)
                    .sum::<usize>()
                    < BYTES_EM_VOO)
    }
}

struct Estado {
    /// Quadros e o instante em que entraram.
    fila: VecDeque<(Quadro, Instant)>,
    janela: Janela,
    parametros: ParameterSets,
    superficie: Option<(u16, u16, u16)>,
    esperando_idr: bool,
    /// Janela do cliente minimizada: nada é guardado nem pedido à fonte.
    suprimido: bool,
    descartados: u64,
    medidor: Medidor,
    adaptacao: Option<Adaptacao>,
    /// O aviso de "sem sinal" está na tela.
    avisando: bool,
}

impl Estado {
    fn novo(inicio: Instant) -> Self {
        Self {
            fila: VecDeque::new(),
            janela: Janela::default(),
            parametros: ParameterSets::default(),
            superficie: None,
            esperando_idr: true,
            suprimido: false,
            descartados: 0,
            medidor: Medidor::novo(inicio),
            adaptacao: None,
            avisando: false,
        }
    }

    /// Põe o aviso na fila, se o kvmd diz que não há sinal e a fonte parou.
    fn avisar(&mut self, sem_sinal: bool, agora: Instant) {
        let parada = agora.saturating_duration_since(self.medidor.ultimo_quadro);
        if self.avisando || self.suprimido || !sem_sinal || parada < ANTES_DO_AVISO {
            return;
        }
        info!("sem sinal de vídeo: mostrando o aviso");
        self.avisando = true;
        self.fila.clear();
        // O que vier da fonte depois precisa começar num IDR.
        self.esperando_idr = true;
        // Direto na fila: os parâmetros dele não são os da fonte.
        self.fila
            .extend(aviso::quadros().map(|quadro| (quadro, agora)));
    }

    /// A fonte voltou: tira o aviso e recomeça num IDR.
    fn retomar(&mut self, pedir_idr: &crate::video::PedidoIdr) {
        if std::mem::take(&mut self.avisando) {
            self.ressincronizar(pedir_idr);
        }
    }

    fn enfileirar(
        &mut self,
        mut quadro: Quadro,
        agora: Instant,
        pedir_idr: &crate::video::PedidoIdr,
    ) {
        self.vencer(agora, pedir_idr);
        let unidade = AccessUnit::parse(&quadro.dados);
        self.parametros.update(&unidade);
        if self.suprimido {
            return;
        }
        if self.esperando_idr {
            if !quadro.idr {
                self.descartados += 1;
                pedir_idr.pedir();
                return;
            }
            // O decodificador pode estar começando agora: o IDR leva SPS e PPS.
            if let Some(chave) = self.parametros.key_access_unit(&unidade) {
                quadro.dados = chave.data;
            }
            self.esperando_idr = false;
        }
        if self.fila.len() >= FILA_MAXIMA {
            self.descartados += self.fila.len() as u64 + 1;
            self.congestionou();
            self.ressincronizar(pedir_idr);
            return;
        }
        self.fila.push_back((quadro, agora));
    }

    /// Acompanha a minimização da janela. Na volta pede o IDR de imediato.
    fn suprimir(&mut self, suprimido: bool, pedir_idr: &crate::video::PedidoIdr) {
        if std::mem::replace(&mut self.suprimido, suprimido) == suprimido {
            return;
        }
        if suprimido {
            self.fila.clear();
            self.esperando_idr = true;
            // Na volta, o aviso é mandado de novo se ainda for o caso.
            self.avisando = false;
        } else {
            pedir_idr.pedir();
        }
    }

    /// Desiste da fila se o quadro da frente esperou demais.
    fn vencer(&mut self, agora: Instant, pedir_idr: &crate::video::PedidoIdr) {
        let vencida = self.fila.front().is_some_and(|(quadro, entrada)| {
            let maxima = if quadro.idr {
                IDADE_MAXIMA_IDR
            } else {
                IDADE_MAXIMA
            };
            agora.saturating_duration_since(*entrada) > maxima
        });
        if vencida {
            self.descartados += self.fila.len() as u64;
            self.congestionou();
            // Se o aviso venceu sem sair, é mandado de novo.
            self.avisando = false;
            self.ressincronizar(pedir_idr);
        }
    }

    /// A rede não deu conta: um quadro venceu ou a fila encheu.
    fn congestionou(&mut self) {
        if let Some(adaptacao) = &mut self.adaptacao {
            adaptacao.descartou();
        }
    }

    fn ressincronizar(&mut self, pedir_idr: &crate::video::PedidoIdr) {
        self.fila.clear();
        self.esperando_idr = true;
        pedir_idr.pedir();
    }
}

impl Envio {
    async fn transmitir(self, mut fluxo: FluxoVideo) {
        // Declarado antes de tudo: roda depois que um cadeado preso já foi solto.
        let _vigia = VigiaPanico {
            remetente: Arc::clone(&self.remetente),
            grafico: Arc::clone(&self.grafico),
        };
        let inicio = Instant::now();
        let mut estado = Estado::novo(inicio);
        let maxima = self.opcoes.taxa_maxima;
        estado.adaptacao = (maxima > 0).then(|| Adaptacao::nova(maxima, inicio));
        // Uma sessão nova começa na taxa configurada. Com a taxa fixa, nem avisa:
        // um aviso geraria um pedido ao kvmd.
        if maxima > 0 {
            self.opcoes.estado.taxa.send_replace(None);
        }
        // Reavalia a janela mesmo sem quadro novo.
        let mut relogio = tokio::time::interval(Duration::from_millis(5));
        fluxo.idr.pedir();

        loop {
            let recebido = tokio::select! {
                quadro = fluxo.quadros.recv() => match quadro {
                    Some(quadro) => Some(quadro),
                    None => {
                        warn!("a fonte de vídeo encerrou");
                        self.desconectar("fonte de vídeo encerrada");
                        return;
                    }
                },
                // Uma confirmação abre a janela: envia sem esperar o relógio.
                _ = self.confirmado.notified() => None,
                _ = relogio.tick() => None,
            };
            estado.suprimir(self.suprimido.load(Ordering::Relaxed), &fluxo.idr);
            if let Some(quadro) = recebido {
                if let Some(silencio) = estado.medidor.recebido(Instant::now()) {
                    info!(segundos = silencio.as_secs(), "os quadros voltaram");
                }
                estado.retomar(&fluxo.idr);
                estado.enfileirar(quadro, Instant::now(), &fluxo.idr);
                estado.medidor.fila_maxima = estado.medidor.fila_maxima.max(estado.fila.len());
            }
            if self.opcoes.aviso_sem_sinal {
                let sem_sinal = self.opcoes.estado.sem_sinal.load(Ordering::Relaxed);
                estado.avisar(sem_sinal, Instant::now());
            }
            if !self.escoar(&mut estado, &fluxo, inicio) {
                return;
            }
            self.adaptar(&mut estado);
            self.relatar(&mut estado);
        }
    }

    fn adaptar(&self, estado: &mut Estado) {
        let Some(adaptacao) = &mut estado.adaptacao else {
            return;
        };
        if let Some(taxa) = adaptacao.avaliar(Instant::now()) {
            self.opcoes.estado.taxa.send_replace(Some(taxa));
        }
    }

    fn relatar(&self, estado: &mut Estado) {
        let agora = Instant::now();
        if let Some(silencio) = estado.medidor.parada(agora) {
            warn!(segundos = silencio.as_secs(), "sem quadros da fonte");
        }
        let Some(resumo) = estado.medidor.resumir(agora, estado.descartados) else {
            return;
        };
        let (rtt, em_voo) = {
            let mut servidor = self.grafico.lock().unwrap();
            let rtt = servidor.qoe_snapshot().filter(|q| q.total_rtt_samples > 0);
            servidor.reset_qoe();
            (rtt, servidor.frames_in_flight())
        };
        let parada = agora.saturating_duration_since(estado.medidor.ultimo_quadro);
        info!(
            fps = format_args!("{:.1}", resumo.fps),
            kbps = format_args!("{:.0}", resumo.kbps),
            rtt_ms = format_args!("{:.0}", rtt.as_ref().map_or(f32::NAN, |q| q.avg_rtt_ms)),
            rtt_max_ms = format_args!("{:.0}", rtt.as_ref().map_or(f32::NAN, |q| q.max_rtt_ms)),
            fila = estado.fila.len(),
            fila_maxima = resumo.fila_maxima,
            em_voo,
            janela = estado.janela.quadros(),
            rtt_min_ms = estado.janela.rtt_minimo.map_or(0, |r| r.as_millis()),
            descartados = resumo.descartados,
            idrs = resumo.idrs,
            janela_minimizada = self.suprimido.load(Ordering::Relaxed),
            sem_quadros_ha_s = parada.as_secs(),
            largura = estado.superficie.map_or(0, |s| s.1),
            altura = estado.superficie.map_or(0, |s| s.2),
            taxa_adaptada = estado.adaptacao.as_ref().map_or(0, Adaptacao::atual),
            "resumo do vídeo"
        );
    }

    /// Envia o que couber na janela. Devolve `false` quando a sessão acabou.
    fn escoar(&self, estado: &mut Estado, fluxo: &FluxoVideo, inicio: Instant) -> bool {
        let (mensagens, canal) = {
            let mut servidor = self.grafico.lock().unwrap();
            if !servidor.is_ready() {
                // Fila vencida antes de o canal abrir não é problema de rede.
                if let Some(adaptacao) = &mut estado.adaptacao {
                    adaptacao.zerar();
                }
                return true;
            }
            if !servidor.supports_avc420() {
                drop(servidor);
                warn!("o cliente não aceita AVC420");
                self.desconectar("cliente sem AVC420");
                return false;
            }
            if estado.suprimido {
                return true;
            }
            let antes = Instant::now().checked_sub(SEM_RESPOSTA);
            if antes.is_some_and(|antes| !servidor.expire_frames(antes).is_empty()) {
                drop(servidor);
                warn!("cliente sem confirmar quadros");
                self.derrubar("cliente sem resposta");
                return false;
            }
            if let Some(rtt) = servidor.qoe_snapshot().filter(|q| q.total_rtt_samples > 0) {
                estado
                    .janela
                    .observar(Duration::from_secs_f32(rtt.min_rtt_ms / 1000.0));
            }
            servidor.set_max_frames_in_flight(estado.janela.quadros());
            estado.vencer(Instant::now(), &fluxo.idr);
            while let Some(&(ref quadro, entrada)) = estado.fila.front() {
                if servidor.should_backpressure()
                    || !estado.janela.cabe(servidor.frames_in_flight())
                {
                    break;
                }
                let (largura, altura) = (quadro.largura, quadro.altura);
                let superficie = match estado.superficie {
                    Some((id, l, a)) if (l, a) == (largura, altura) => id,
                    anterior => {
                        if anterior.is_some() {
                            info!(largura, altura, "a resolução mudou");
                            servidor.resize(largura, altura);
                        } else {
                            servidor.set_output_dimensions(largura, altura);
                        }
                        self.dimensoes.definir(largura, altura);
                        let Some(id) = servidor.create_surface(largura, altura) else {
                            break;
                        };
                        servidor.map_surface_to_output(id, 0, 0);
                        estado.superficie = Some((id, largura, altura));
                        id
                    }
                };
                let regiao = [Avc420Region::full_frame(largura, altura, 22)];
                let tempo = inicio.elapsed().as_millis() as u32;
                match servidor.try_send_avc420_frame(superficie, &quadro.dados, &regiao, tempo) {
                    Ok(_) => {
                        estado.medidor.enviado(quadro.dados.len(), quadro.idr);
                        estado.janela.enviado(quadro.dados.len());
                        if let Some(adaptacao) = &mut estado.adaptacao {
                            adaptacao.enviado(entrada.elapsed());
                        }
                        estado.fila.pop_front();
                    }
                    Err(erro) => {
                        warn!(%erro, "quadro recusado");
                        estado.ressincronizar(&fluxo.idr);
                    }
                }
            }
            (servidor.drain_output(), servidor.channel_id())
        };

        let (Some(canal), false) = (canal, mensagens.is_empty()) else {
            return true;
        };
        match ironrdp_dvc::encode_dvc_messages(
            canal,
            mensagens,
            ironrdp_svc::ChannelFlags::SHOW_PROTOCOL,
        ) {
            Ok(messages) => self.enviar(ServerEvent::Egfx(EgfxServerMessage::SendMessages {
                messages,
            })),
            Err(erro) => {
                warn!(%erro, "falha ao codificar mensagens gráficas");
                false
            }
        }
    }

    fn enviar(&self, evento: ServerEvent) -> bool {
        self.remetente
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|r| r.send(evento).is_ok())
    }

    /// Para um cliente que sumiu: aborta a conexão sem mandar o motivo. Um
    /// Set Error Info enfileirado poderia chegar quando a rede voltasse, e
    /// quem o recebe não usa o cookie de reconexão.
    fn derrubar(&self, motivo: &str) {
        if self.enlace.upgrade().is_some_and(|e| e.abortar()) {
            info!(motivo, "conexão abortada");
        } else {
            // Sem socket para fechar, resta pedir ao servidor.
            self.desconectar(motivo);
        }
    }

    fn desconectar(&self, motivo: &str) {
        // `Disconnect` é ignorado sem cliente; `Quit` pararia o servidor.
        info!(motivo, "desconectando o cliente");
        let erro =
            ErrorInfo::ProtocolIndependentCode(ProtocolIndependentCode::RpcInitiatedDisconnect);
        self.enviar(ServerEvent::Disconnect(erro));
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use ironrdp_dvc::DvcProcessor as _;
    use ironrdp_egfx::pdu::{CapabilitiesV81Flags, FrameAcknowledgePdu, GfxPdu, QueueDepth};
    use ironrdp_egfx::server::GraphicsPipelineServer;

    /// O que a sessão faz, em tempo simulado: fonte a 60 fps, um enlace com
    /// `ida_e_volta` e `banda` (bytes/s) e um cliente que confirma na hora.
    fn simular(
        ida_e_volta: Duration,
        banda: Option<u64>,
        quadro: usize,
        adaptar: bool,
    ) -> Simulacao {
        let inicio = Instant::now();
        let ms = Duration::from_millis(1);
        let mut estado = Estado::novo(inicio);
        let pedido = crate::video::PedidoIdr::default();
        pedido.pedir();
        // (instante da confirmação, instante do envio)
        let mut em_voo: VecDeque<(Instant, Instant)> = VecDeque::new();
        let mut enlace_livre = inicio;
        let mut saida = Simulacao::default();
        for passo in 0..30_000u64 {
            let agora = inicio + ms * passo as u32;
            while let Some(&(confirmacao, envio)) = em_voo.front() {
                if confirmacao > agora {
                    break;
                }
                em_voo.pop_front();
                if adaptar {
                    estado.janela.observar(confirmacao - envio);
                }
            }
            if passo * 60 / 1000 != (passo + 1) * 60 / 1000 {
                let idr = pedido.tomar();
                saida.idrs += u32::from(idr);
                estado.enfileirar(
                    Quadro {
                        dados: vec![0; quadro],
                        idr,
                        largura: 1,
                        altura: 1,
                    },
                    agora,
                    &pedido,
                );
            }
            estado.vencer(agora, &pedido);
            while estado.janela.cabe(em_voo.len() as u32) {
                let Some((q, entrada)) = estado.fila.pop_front() else {
                    break;
                };
                let transmissao = banda.map_or(Duration::ZERO, |b| {
                    Duration::from_secs_f64(q.dados.len() as f64 / b as f64)
                });
                enlace_livre = enlace_livre.max(agora) + transmissao;
                em_voo.push_back((enlace_livre + ida_e_volta, agora));
                estado.janela.enviado(q.dados.len());
                saida.entregues += 1;
                saida.atraso_maximo = saida.atraso_maximo.max(enlace_livre - entrada);
            }
        }
        saida.fps = f64::from(saida.entregues) / 30.0;
        saida.janela = estado.janela.quadros();
        saida.descartados = estado.descartados;
        saida
    }

    #[derive(Debug, Default)]
    struct Simulacao {
        entregues: u32,
        fps: f64,
        idrs: u32,
        descartados: u64,
        janela: u32,
        /// Da fila até o último byte no enlace.
        atraso_maximo: Duration,
    }

    #[test]
    fn a_janela_acompanha_o_rtt() {
        let ms = Duration::from_millis;
        for rtt in [5, 50, 100, 150, 200, 300] {
            let fixa = simular(ms(rtt), None, 20_000, false);
            let adaptada = simular(ms(rtt), None, 20_000, true);
            println!("rtt {rtt} ms\n  fixa     {fixa:?}\n  adaptada {adaptada:?}");
            assert!(adaptada.fps > 59.0, "rtt {rtt}: {adaptada:?}");
            assert_eq!((adaptada.idrs, adaptada.descartados), (1, 0), "rtt {rtt}");
            if rtt > 100 {
                // O problema: 6 quadros por ida e volta, com descarte e IDR em ciclo.
                assert!(
                    fixa.fps < 6000.0 / rtt as f64 + 1.0 && fixa.idrs > 10,
                    "rtt {rtt}: {fixa:?}"
                );
            }
        }
        assert_eq!(simular(ms(5), None, 20_000, true).janela, EM_VOO);
    }

    #[test]
    fn enlace_saturado_nao_infla_a_janela_nem_o_atraso() {
        // 10 Mbit/s de vídeo num enlace de 5 Mbit/s.
        let s = simular(Duration::from_millis(20), Some(625_000), 20_833, true);
        println!("{s:?}");
        assert!(s.janela <= EM_VOO + 1, "{s:?}");
        assert!(s.atraso_maximo < Duration::from_millis(800), "{s:?}");
    }

    #[test]
    fn a_janela_tem_teto_em_bytes() {
        let mut janela = Janela::default();
        janela.observar(Duration::from_secs(1));
        assert_eq!(janela.quadros(), EM_VOO_MAXIMO);
        for _ in 0..40 {
            janela.enviado(200 * 1024);
        }
        // Abaixo do mínimo de quadros, os bytes não seguram.
        assert!(janela.cabe(EM_VOO - 1));
        assert!(janela.cabe(7));
        assert!(!janela.cabe(8));
    }

    #[test]
    fn fila_vence_pela_idade() {
        let (t, ms) = (Instant::now(), Duration::from_millis);
        let pedido = crate::video::PedidoIdr::default();
        let mut estado = Estado::novo(t);
        let quadro = |idr| Quadro {
            dados: Vec::new(),
            idr,
            largura: 1,
            altura: 1,
        };
        estado.enfileirar(quadro(true), t, &pedido);
        estado.vencer(t + ms(1900), &pedido);
        assert_eq!(estado.fila.len(), 1, "um IDR espera mais");
        estado.fila.clear();
        estado.enfileirar(quadro(false), t, &pedido);
        estado.vencer(t + ms(500), &pedido);
        assert_eq!(estado.fila.len(), 1);
        estado.enfileirar(quadro(false), t + ms(501), &pedido);
        assert!(estado.fila.is_empty() && estado.esperando_idr && pedido.tomar());
        assert_eq!(estado.descartados, 2);
    }

    #[tokio::test]
    async fn panico_no_envio_desconecta_o_cliente() {
        let grafico: GfxServerHandle = Arc::new(Mutex::new(
            ironrdp_egfx::server::GraphicsPipelineServer::new(Box::<Negociacao>::default()),
        ));
        // Cadeado envenenado: o primeiro `unwrap` da tarefa entra em pânico.
        let alvo = Arc::clone(&grafico);
        let _ = std::thread::spawn(move || {
            let _preso = alvo.lock().unwrap();
            panic!("de propósito");
        })
        .join();
        let (eventos, mut recebidos) = tokio::sync::mpsc::unbounded_channel();
        let envio = Envio {
            grafico: Arc::clone(&grafico),
            remetente: Arc::new(Mutex::new(Some(eventos))),
            dimensoes: Dimensoes::nova(1920, 1080),
            suprimido: Arc::default(),
            confirmado: Arc::default(),
            opcoes: OpcoesVideo::default(),
            enlace: Weak::new(),
        };
        let (_quadros, recepcao) = tokio::sync::mpsc::channel(1);
        let fluxo = FluxoVideo {
            quadros: recepcao,
            idr: Default::default(),
        };
        assert!(
            tokio::spawn(envio.transmitir(fluxo))
                .await
                .is_err_and(|e| e.is_panic())
        );
        assert!(matches!(
            recebidos.try_recv(),
            Ok(ServerEvent::Disconnect(_))
        ));
        assert!(!grafico.is_poisoned());
    }

    /// Canal gráfico já negociado com um cliente que aceita AVC420.
    fn grafico_pronto() -> GfxServerHandle {
        use ironrdp_dvc::DvcProcessor as _;
        use ironrdp_egfx::pdu::{CapabilitiesV107Flags, GfxPdu};

        let mut servidor =
            ironrdp_egfx::server::GraphicsPipelineServer::new(Box::new(Negociacao {
                confirmado: Arc::default(),
            }));
        let anuncio = GfxPdu::CapabilitiesAdvertise(CapabilitiesAdvertisePdu::from_typed(&[
            CapabilitySet::V10_7 {
                flags: CapabilitiesV107Flags::empty(),
            },
        ]));
        servidor.start(1).unwrap();
        servidor
            .process(1, &ironrdp_core::encode_vec(&anuncio).unwrap())
            .unwrap();
        assert!(servidor.is_ready() && servidor.supports_avc420());
        Arc::new(Mutex::new(servidor))
    }

    /// Envio sem vídeo, ligado a `enlace`, e o que ele pede ao servidor.
    fn envio_com(
        opcoes: OpcoesVideo,
        enlace: Weak<Trafego>,
    ) -> (Envio, tokio::sync::mpsc::UnboundedReceiver<ServerEvent>) {
        let (eventos, recebidos) = tokio::sync::mpsc::unbounded_channel();
        let envio = Envio {
            grafico: grafico_pronto(),
            remetente: Arc::new(Mutex::new(Some(eventos))),
            dimensoes: Dimensoes::nova(1920, 1080),
            suprimido: Arc::default(),
            confirmado: Arc::default(),
            opcoes,
            enlace,
        };
        (envio, recebidos)
    }

    #[tokio::test]
    async fn cliente_sem_resposta_cai_sem_receber_o_motivo() {
        use tokio::io::AsyncReadExt as _;

        let trafegos = crate::trafego::Trafegos::default();
        let mut fonte = crate::rede::Fonte::ouvir("127.0.0.1:0".parse().unwrap())
            .unwrap()
            .observando(trafegos.clone());
        let destino = fonte.endereco().unwrap();
        let (aceito, cliente) = tokio::join!(
            ironrdp_server::ConnectionSource::accept(&mut fonte),
            tokio::net::TcpStream::connect(destino)
        );
        let mut servidor = aceito.unwrap().unwrap().stream;
        let mut cliente = cliente.unwrap();
        let trafego = trafegos.tomar(cliente.local_addr().unwrap()).unwrap();
        let (envio, mut recebidos) = envio_com(OpcoesVideo::default(), Arc::downgrade(&trafego));

        envio.derrubar("teste");
        assert!(recebidos.try_recv().is_err(), "pediu o envio do motivo");
        let prazo = Duration::from_secs(3);
        let mut resto = [0; 16];
        // O servidor vê o fim na leitura, e o cliente não recebe dado nenhum.
        let lido = tokio::time::timeout(prazo, servidor.read(&mut resto)).await;
        assert!(matches!(lido, Ok(Ok(0) | Err(_))), "{lido:?}");
        drop(servidor);
        let lido = tokio::time::timeout(prazo, cliente.read(&mut resto)).await;
        assert!(matches!(lido, Ok(Ok(0) | Err(_))), "{lido:?}");
        // Sem socket, ainda desconecta pelo servidor.
        envio.derrubar("teste");
        assert!(matches!(
            recebidos.try_recv(),
            Ok(ServerEvent::Disconnect(_))
        ));
    }

    #[tokio::test]
    async fn taxa_fixa_nao_avisa_o_kvmd() {
        for (maxima, avisa) in [(0, false), (20_000, true)] {
            let opcoes = OpcoesVideo {
                taxa_maxima: maxima,
                ..Default::default()
            };
            let taxa = opcoes.estado.taxa.subscribe();
            let (envio, _recebidos) = envio_com(opcoes, Weak::new());
            let (_quadros, recepcao) = tokio::sync::mpsc::channel(1);
            let tarefa = tokio::spawn(envio.transmitir(FluxoVideo {
                quadros: recepcao,
                idr: Default::default(),
            }));
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(taxa.has_changed().unwrap(), avisa, "{maxima}");
            tarefa.abort();
        }
    }

    #[tokio::test]
    async fn janela_minimizada_nao_pede_idr_ate_voltar() {
        let suprimido = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (eventos, mut recebidos) = tokio::sync::mpsc::unbounded_channel();
        let envio = Envio {
            grafico: grafico_pronto(),
            remetente: Arc::new(Mutex::new(Some(eventos))),
            dimensoes: Dimensoes::nova(1920, 1080),
            suprimido: Arc::clone(&suprimido),
            confirmado: Arc::default(),
            opcoes: OpcoesVideo::default(),
            enlace: Weak::new(),
        };
        let (quadros, recepcao) = tokio::sync::mpsc::channel(1);
        let pedido = crate::video::PedidoIdr::default();
        let tarefa = tokio::spawn(envio.transmitir(FluxoVideo {
            quadros: recepcao,
            idr: pedido.clone(),
        }));
        let quadro = |idr| Quadro {
            dados: vec![0, 0, 0, 1, if idr { 0x65 } else { 0x41 }, 0x88],
            idr,
            largura: 1920,
            altura: 1080,
        };
        let passo = || tokio::time::sleep(Duration::from_millis(20));
        passo().await;
        pedido.tomar(); // o do começo da sessão

        // Uma fonte que atende cada pedido no quadro seguinte.
        let mut pedidos = 0;
        let mut idr = true;
        for _ in 0..20 {
            quadros.send(quadro(idr)).await.unwrap();
            passo().await;
            idr = pedido.tomar();
            pedidos += u32::from(idr);
        }
        assert_eq!(pedidos, 0, "IDR pedido com a janela minimizada");

        // Na volta o pedido sai sem esperar o próximo quadro da fonte.
        suprimido.store(false, Ordering::Relaxed);
        passo().await;
        assert!(pedido.tomar(), "a janela voltou e nenhum IDR foi pedido");
        assert!(recebidos.try_recv().is_err());
        quadros.send(quadro(true)).await.unwrap();
        passo().await;
        assert!(matches!(recebidos.try_recv(), Ok(ServerEvent::Egfx(_))));
        tarefa.abort();
    }

    /// Uma mensagem do cliente no canal gráfico.
    fn do_cliente(grafico: &GfxServerHandle, pdu: GfxPdu) {
        let dados = ironrdp_core::encode_vec(&pdu).unwrap();
        grafico.lock().unwrap().process(1, &dados).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn confirmacao_libera_o_proximo_quadro_sem_esperar_o_relogio() {
        let confirmado = Arc::<Notify>::default();
        let grafico: GfxServerHandle = Arc::new(Mutex::new(GraphicsPipelineServer::new(Box::new(
            Negociacao {
                confirmado: Arc::clone(&confirmado),
            },
        ))));
        grafico.lock().unwrap().start(1).unwrap();
        let capacidades = CapabilitiesAdvertisePdu::from_typed(&[CapabilitySet::V8_1 {
            flags: CapabilitiesV81Flags::AVC420_ENABLED,
        }]);
        do_cliente(&grafico, GfxPdu::CapabilitiesAdvertise(capacidades));
        let (eventos, mut recebidos) = tokio::sync::mpsc::unbounded_channel();
        let envio = Envio {
            grafico: Arc::clone(&grafico),
            remetente: Arc::new(Mutex::new(Some(eventos))),
            dimensoes: Dimensoes::nova(64, 64),
            suprimido: Arc::default(),
            confirmado,
            opcoes: OpcoesVideo::default(),
            enlace: Weak::new(),
        };
        let (quadros, recepcao) = tokio::sync::mpsc::channel(16);
        // Cinco quadros além da janela, que ficam na fila.
        for i in 0..EM_VOO + 5 {
            let quadro = Quadro {
                dados: vec![0, 0, 0, 1, if i == 0 { 0x65 } else { 0x41 }, 0],
                idr: i == 0,
                largura: 64,
                altura: 64,
            };
            quadros.try_send(quadro).unwrap();
        }
        let tarefa = tokio::spawn(envio.transmitir(FluxoVideo {
            quadros: recepcao,
            idr: Default::default(),
        }));
        let ms = Duration::from_millis;
        // Uma confirmação em cada fase do relógio de 5 ms.
        for quadro in 0..5 {
            tokio::time::sleep(ms(11)).await;
            while recebidos.try_recv().is_ok() {}
            assert_eq!(grafico.lock().unwrap().frames_in_flight(), EM_VOO);
            let antes = tokio::time::Instant::now();
            let confirmacao = FrameAcknowledgePdu {
                queue_depth: QueueDepth::Unavailable,
                frame_id: quadro,
                total_frames_decoded: quadro + 1,
            };
            do_cliente(&grafico, GfxPdu::FrameAcknowledge(confirmacao));
            assert!(matches!(recebidos.recv().await, Some(ServerEvent::Egfx(_))));
            assert_eq!(antes.elapsed(), Duration::ZERO, "confirmação {quadro}");
        }
        tarefa.abort();
    }

    #[test]
    fn o_aviso_so_entra_sem_sinal_e_com_a_fonte_parada() {
        let (t, s) = (Instant::now(), Duration::from_secs);
        let pedido = crate::video::PedidoIdr::default();
        let mut estado = Estado::novo(t);
        estado.avisar(true, t + s(2));
        // Fonte parada com sinal (ou sem informação): nada muda na tela.
        estado.avisar(false, t + s(60));
        assert!(estado.fila.is_empty());
        estado.avisar(true, t + s(3));
        assert_eq!(estado.fila.len(), 2);
        estado.avisar(true, t + s(4));
        assert_eq!(estado.fila.len(), 2, "o aviso vai uma vez só");
        // A fonte volta: o aviso sai e o primeiro quadro tem de ser um IDR.
        estado.retomar(&pedido);
        assert!(estado.fila.is_empty() && estado.esperando_idr && pedido.tomar());
        estado.retomar(&pedido);
        assert!(!pedido.tomar());
    }

    #[tokio::test(start_paused = true)]
    async fn aviso_de_sem_sinal_chega_ao_cliente() {
        let (eventos, mut recebidos) = tokio::sync::mpsc::unbounded_channel();
        let opcoes = OpcoesVideo {
            aviso_sem_sinal: true,
            ..Default::default()
        };
        opcoes.estado.sem_sinal.store(true, Ordering::Relaxed);
        let envio = Envio {
            grafico: grafico_pronto(),
            remetente: Arc::new(Mutex::new(Some(eventos))),
            dimensoes: Dimensoes::nova(1280, 720),
            suprimido: Arc::default(),
            confirmado: Arc::default(),
            opcoes,
            enlace: Weak::new(),
        };
        let dimensoes = envio.dimensoes.clone();
        let (_quadros, recepcao) = tokio::sync::mpsc::channel(1);
        // O relógio do medidor é o real: a espera também.
        tokio::time::resume();
        let tarefa = tokio::spawn(envio.transmitir(FluxoVideo {
            quadros: recepcao,
            idr: Default::default(),
        }));
        let evento = tokio::time::timeout(ANTES_DO_AVISO * 2, recebidos.recv()).await;
        assert!(matches!(evento, Ok(Some(ServerEvent::Egfx(_)))));
        assert_eq!(dimensoes.obter(), (1920, 1080));
        tarefa.abort();
    }

    /// Enlace mais lento que a taxa: a adaptação tem de acabar com os descartes.
    #[test]
    fn a_taxa_adaptada_cabe_no_enlace() {
        let inicio = Instant::now();
        let ms = Duration::from_millis(1);
        let pedido = crate::video::PedidoIdr::default();
        let mut estado = Estado::novo(inicio);
        estado.adaptacao = Some(Adaptacao::nova(20_000, inicio));
        // 8 Mbit/s de rede para um teto de 20.
        let banda = 1_000_000.0;
        let mut enlace_livre = inicio;
        let mut em_voo: VecDeque<Instant> = VecDeque::new();
        let (mut taxa, mut antes, mut menor) = (20_000, 0, 20_000);
        for passo in 0..60_000u64 {
            let agora = inicio + ms * passo as u32;
            while em_voo.front().is_some_and(|&c| c <= agora) {
                em_voo.pop_front();
            }
            if passo * 60 / 1000 != (passo + 1) * 60 / 1000 {
                let quadro = Quadro {
                    dados: vec![0; taxa as usize * 1000 / 8 / 60],
                    idr: pedido.tomar() || passo == 0,
                    largura: 1,
                    altura: 1,
                };
                estado.enfileirar(quadro, agora, &pedido);
            }
            estado.vencer(agora, &pedido);
            while estado.janela.cabe(em_voo.len() as u32) {
                let Some((q, entrada)) = estado.fila.pop_front() else {
                    break;
                };
                let transmissao = Duration::from_secs_f64(q.dados.len() as f64 / banda);
                enlace_livre = enlace_livre.max(agora) + transmissao;
                em_voo.push_back(enlace_livre + ms * 10);
                estado.janela.enviado(q.dados.len());
                if let Some(a) = &mut estado.adaptacao {
                    a.enviado(agora - entrada);
                }
            }
            if let Some(nova) = estado.adaptacao.as_mut().and_then(|a| a.avaliar(agora)) {
                taxa = nova;
                menor = menor.min(nova);
            }
            if passo == 30_000 {
                antes = estado.descartados;
            }
        }
        // Nos últimos 30 s, só o que as tentativas de subir custam.
        let depois = estado.descartados - antes;
        assert!(menor < 9000, "{menor}");
        assert!(depois < 150, "{depois} descartes, taxa {taxa}");
    }

    #[test]
    fn resumo_do_intervalo() {
        let t = Instant::now();
        let mut m = Medidor::novo(t);
        for i in 0..600 {
            m.enviado(1000, i % 300 == 0);
        }
        m.fila_maxima = 4;
        assert_eq!(m.resumir(t + Duration::from_secs(29), 3), None);
        let r = m.resumir(t + RESUMO, 3).unwrap();
        assert_eq!(
            r,
            Resumo {
                fps: 20.0,
                kbps: 160.0,
                idrs: 2,
                fila_maxima: 4,
                descartados: 3
            }
        );
        // O intervalo seguinte começa zerado; os descartes são a diferença.
        let r = m.resumir(t + RESUMO * 2, 5).unwrap();
        assert_eq!(
            r,
            Resumo {
                fps: 0.0,
                kbps: 0.0,
                idrs: 0,
                fila_maxima: 0,
                descartados: 2
            }
        );
    }

    #[test]
    fn fonte_parada_avisa_uma_vez_e_conta_a_volta() {
        let (t, s) = (Instant::now(), Duration::from_secs);
        let mut m = Medidor::novo(t);
        assert_eq!(m.parada(t + s(4)), None);
        assert_eq!(m.parada(t + s(5)), Some(s(5)));
        assert_eq!(m.parada(t + s(9)), None);
        // O aviso sobrevive à virada do resumo.
        m.resumir(t + RESUMO, 0);
        assert_eq!(m.parada(t + s(31)), None);
        assert_eq!(m.recebido(t + s(40)), Some(s(40)));
        assert_eq!(m.recebido(t + s(41)), None);
    }
}
