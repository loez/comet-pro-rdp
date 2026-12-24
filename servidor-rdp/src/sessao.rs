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
                    tarefa = Some(tokio::spawn(envio.transmitir(fluxo)));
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
    tarefa: Option<JoinHandle<()>>,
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
        if let Some(tarefa) = &self.tarefa {
            tarefa.abort();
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
    enviados: u64,
    descartados: u64,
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
        let inicio = Instant::now();
        let mut estado = Estado {
            fila: VecDeque::new(),
            parametros: ParameterSets::default(),
            superficie: None,
            esperando_idr: true,
            enviados: 0,
            descartados: 0,
        };
        // Reavalia a janela mesmo sem quadro novo.
        let mut relogio = tokio::time::interval(Duration::from_millis(5));
        fluxo.idr.pedir();

        loop {
            tokio::select! {
                quadro = fluxo.quadros.recv() => match quadro {
                    Some(quadro) => estado.enfileirar(quadro, &fluxo.idr),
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
        }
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
                        estado.fila.pop_front();
                        estado.enviados += 1;
                        if estado.enviados.is_multiple_of(600) {
                            info!(enviados = estado.enviados, descartados = estado.descartados, "quadros");
                        }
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
