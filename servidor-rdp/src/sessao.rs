//! Liga a fonte de vídeo ao canal gráfico do RDP (MS-RDPEGFX, AVC420).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use ironrdp_egfx::annex_b::{AccessUnit, ParameterSets};
use ironrdp_egfx::pdu::{Avc420Region, CapabilitiesAdvertisePdu, CapabilitySet};
use ironrdp_egfx::server::GraphicsPipelineHandler;
use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};
use ironrdp_server::{
    DesktopSize, DisplayContext, DisplayUpdate, EgfxServerMessage, GfxContext, GfxServerFactory, GfxServerHandle,
    RdpServerDisplay, RdpServerDisplayUpdates, ServerEvent, ServerEventSender, ServerResult,
};
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::comum::Dimensoes;
use crate::video::{FluxoVideo, FonteVideo, Quadro};

/// Quadros enviados e ainda sem confirmação (cerca de 100 ms a 60 fps).
const EM_VOO: u32 = 6;
/// Quadros à espera da janela antes de desistir e ressincronizar.
const FILA_MAXIMA: usize = 30;
/// Sem confirmação por este tempo, o cliente é considerado morto.
const SEM_RESPOSTA: Duration = Duration::from_secs(10);
/// Intervalo entre os resumos no log.
const RESUMO: Duration = Duration::from_secs(30);
/// Silêncio da fonte que merece aviso.
const FONTE_PARADA: Duration = Duration::from_secs(5);

type Remetente = Arc<Mutex<Option<UnboundedSender<ServerEvent>>>>;

pub struct Grafico {
    remetente: Remetente,
}

impl ServerEventSender for Grafico {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        *self.remetente.lock().unwrap() = Some(sender);
    }
}

impl GfxServerFactory for Grafico {
    fn build_gfx_handler(&self, _ctx: GfxContext) -> Box<dyn GraphicsPipelineHandler> {
        Box::new(Negociacao)
    }
}

struct Negociacao;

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
}

pub struct Tela {
    remetente: Remetente,
    fonte: Arc<dyn FonteVideo>,
    dimensoes: Dimensoes,
    ocultar_ponteiro: bool,
}

pub fn criar_video(fonte: Arc<dyn FonteVideo>, dimensoes: Dimensoes, ocultar_ponteiro: bool) -> (Grafico, Tela) {
    let remetente = Remetente::default();
    let grafico = Grafico { remetente: Arc::clone(&remetente) };
    let tela = Tela { remetente, fonte, dimensoes, ocultar_ponteiro };
    (grafico, tela)
}

#[async_trait::async_trait]
impl RdpServerDisplay for Tela {
    async fn size(&mut self) -> DesktopSize {
        let (width, height) = self.dimensoes.obter();
        DesktopSize { width, height }
    }

    async fn updates(&mut self, ctx: DisplayContext) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        let mut tarefa = None;
        if let Some(grafico) = ctx.gfx_handle.clone() {
            match self.fonte.abrir() {
                Ok(fluxo) => {
                    let envio = Envio {
                        grafico,
                        remetente: Arc::clone(&self.remetente),
                        dimensoes: self.dimensoes.clone(),
                        suprimido: Arc::clone(&ctx.display_suppressed),
                    };
                    info!("vídeo iniciado");
                    tarefa = Some((tokio::spawn(envio.transmitir(fluxo)), Instant::now()));
                }
                Err(erro) => warn!(%erro, "vídeo indisponível"),
            }
        } else {
            warn!("cliente sem canal gráfico: não há imagem para enviar");
        }
        Ok(Box::new(Atualizacoes { tarefa, ocultar_ponteiro: self.ocultar_ponteiro }))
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
        let erro = ErrorInfo::ProtocolIndependentCode(ProtocolIndependentCode::RpcInitiatedDisconnect);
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
}

struct Estado {
    fila: VecDeque<Quadro>,
    parametros: ParameterSets,
    superficie: Option<(u16, u16, u16)>,
    esperando_idr: bool,
    descartados: u64,
    medidor: Medidor,
}

impl Estado {
    fn enfileirar(&mut self, mut quadro: Quadro, pedir_idr: &crate::video::PedidoIdr) {
        let unidade = AccessUnit::parse(&quadro.dados);
        self.parametros.update(&unidade);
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
            self.ressincronizar(pedir_idr);
            return;
        }
        self.fila.push_back(quadro);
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
        let _vigia = VigiaPanico { remetente: Arc::clone(&self.remetente), grafico: Arc::clone(&self.grafico) };
        let inicio = Instant::now();
        let mut estado = Estado {
            fila: VecDeque::new(),
            parametros: ParameterSets::default(),
            superficie: None,
            esperando_idr: true,
            descartados: 0,
            medidor: Medidor::novo(inicio),
        };
        // Reavalia a janela mesmo sem quadro novo.
        let mut relogio = tokio::time::interval(Duration::from_millis(5));
        fluxo.idr.pedir();

        loop {
            tokio::select! {
                quadro = fluxo.quadros.recv() => match quadro {
                    Some(quadro) => {
                        if let Some(silencio) = estado.medidor.recebido(Instant::now()) {
                            info!(segundos = silencio.as_secs(), "os quadros voltaram");
                        }
                        estado.enfileirar(quadro, &fluxo.idr);
                        estado.medidor.fila_maxima = estado.medidor.fila_maxima.max(estado.fila.len());
                    }
                    None => {
                        warn!("a fonte de vídeo encerrou");
                        self.desconectar("fonte de vídeo encerrada");
                        return;
                    }
                },
                _ = relogio.tick() => {}
            }
            if !self.escoar(&mut estado, &fluxo, inicio) {
                return;
            }
            self.relatar(&mut estado);
        }
    }

    fn relatar(&self, estado: &mut Estado) {
        let agora = Instant::now();
        if let Some(silencio) = estado.medidor.parada(agora) {
            warn!(segundos = silencio.as_secs(), "sem quadros da fonte");
        }
        let Some(resumo) = estado.medidor.resumir(agora, estado.descartados) else { return };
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
            descartados = resumo.descartados,
            idrs = resumo.idrs,
            janela_minimizada = self.suprimido.load(Ordering::Relaxed),
            sem_quadros_ha_s = parada.as_secs(),
            "resumo do vídeo"
        );
    }

    /// Envia o que couber na janela. Devolve `false` quando a sessão acabou.
    fn escoar(&self, estado: &mut Estado, fluxo: &FluxoVideo, inicio: Instant) -> bool {
        let (mensagens, canal) = {
            let mut servidor = self.grafico.lock().unwrap();
            if !servidor.is_ready() {
                return true;
            }
            if !servidor.supports_avc420() {
                drop(servidor);
                warn!("o cliente não aceita AVC420");
                self.desconectar("cliente sem AVC420");
                return false;
            }
            if self.suprimido.load(Ordering::Relaxed) {
                // Janela minimizada: retoma por um IDR quando voltar.
                if !estado.esperando_idr {
                    estado.ressincronizar(&fluxo.idr);
                }
                return true;
            }
            let antes = Instant::now().checked_sub(SEM_RESPOSTA);
            if antes.is_some_and(|antes| !servidor.expire_frames(antes).is_empty()) {
                drop(servidor);
                warn!("cliente sem confirmar quadros");
                self.desconectar("cliente sem resposta");
                return false;
            }
            while let Some(quadro) = estado.fila.front() {
                if servidor.should_backpressure() {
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
        match ironrdp_dvc::encode_dvc_messages(canal, mensagens, ironrdp_svc::ChannelFlags::SHOW_PROTOCOL) {
            Ok(messages) => self.enviar(ServerEvent::Egfx(EgfxServerMessage::SendMessages { messages })),
            Err(erro) => {
                warn!(%erro, "falha ao codificar mensagens gráficas");
                false
            }
        }
    }

    fn enviar(&self, evento: ServerEvent) -> bool {
        self.remetente.lock().unwrap().as_ref().is_some_and(|r| r.send(evento).is_ok())
    }

    fn desconectar(&self, motivo: &str) {
        // `Disconnect` é ignorado sem cliente; `Quit` pararia o servidor.
        info!(motivo, "desconectando o cliente");
        let erro = ErrorInfo::ProtocolIndependentCode(ProtocolIndependentCode::RpcInitiatedDisconnect);
        self.enviar(ServerEvent::Disconnect(erro));
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[tokio::test]
    async fn panico_no_envio_desconecta_o_cliente() {
        let grafico: GfxServerHandle =
            Arc::new(Mutex::new(ironrdp_egfx::server::GraphicsPipelineServer::new(Box::new(Negociacao))));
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
        };
        let (_quadros, recepcao) = tokio::sync::mpsc::channel(1);
        let fluxo = FluxoVideo { quadros: recepcao, idr: Default::default() };
        assert!(tokio::spawn(envio.transmitir(fluxo)).await.is_err_and(|e| e.is_panic()));
        assert!(matches!(recebidos.try_recv(), Ok(ServerEvent::Disconnect(_))));
        assert!(!grafico.is_poisoned());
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
        assert_eq!(r, Resumo { fps: 20.0, kbps: 160.0, idrs: 2, fila_maxima: 4, descartados: 3 });
        // O intervalo seguinte começa zerado; os descartes são a diferença.
        let r = m.resumir(t + RESUMO * 2, 5).unwrap();
        assert_eq!(r, Resumo { fps: 0.0, kbps: 0.0, idrs: 0, fila_maxima: 0, descartados: 2 });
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
