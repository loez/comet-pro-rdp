//! Área de transferência do cliente, digitada no computador controlado.
//!
//! Só do cliente para o alvo: o texto copiado fica guardado e é digitado
//! quando o usuário aperta Ctrl+Alt+Insert
//! (ou Ctrl+Alt+Shift+V).

use std::sync::{Arc, Mutex, MutexGuard};

use ironrdp_cliprdr::backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory};
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest, FileContentsResponse,
    FormatDataRequest, FormatDataResponse, LockDataId,
};
use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};
use ironrdp_server::{CliprdrServerFactory, ServerEvent, ServerEventSender};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{debug, warn};

use crate::kvmd::Kvmd;

/// Textos maiores são recusados inteiros, para não digitar pela metade.
const TEXTO_MAXIMO: usize = 4096;

type Remetente = Arc<Mutex<Option<UnboundedSender<ServerEvent>>>>;
type Texto = Arc<Mutex<Option<String>>>;

fn travar<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Fabrica {
    kvmd: Kvmd,
    remetente: Remetente,
    texto: Texto,
}

pub fn fabrica(kvmd: Kvmd) -> Option<Box<dyn CliprdrServerFactory>> {
    let texto = Texto::default();
    let (guardado, destino) = (Arc::clone(&texto), kvmd.clone());
    kvmd.ao_pedir_colagem(Arc::new(move || {
        let Some(texto) = travar(&guardado).clone() else {
            debug!("atalho de colar sem texto copiado");
            return;
        };
        let destino = destino.clone();
        tokio::spawn(async move {
            if let Err(erro) = destino.digitar(&texto).await {
                warn!(erro = %format_args!("{erro:#}"), "falha ao digitar o texto copiado");
            }
        });
    }));
    Some(Box::new(Fabrica {
        kvmd,
        remetente: Remetente::default(),
        texto,
    }))
}

impl ServerEventSender for Fabrica {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        // O construtor do servidor entrega o remetente aqui; aproveita para
        // encerrar a sessão RDP quando o kvmd cair. `Disconnect` é ignorado
        // sem cliente conectado, ao contrário de `Quit`, que pararia o servidor.
        let remetente = sender.clone();
        self.kvmd.ao_cair(Arc::new(move || {
            let motivo = ErrorInfo::ProtocolIndependentCode(ProtocolIndependentCode::RpcInitiatedDisconnect);
            let _ = remetente.send(ServerEvent::Disconnect(motivo));
        }));
        *travar(&self.remetente) = Some(sender);
    }
}

impl CliprdrBackendFactory for Fabrica {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        travar(&self.texto).take();
        Box::new(Recebimento {
            remetente: Arc::clone(&self.remetente),
            texto: Arc::clone(&self.texto),
            pendentes: 0,
            ha_texto: false,
        })
    }
}

impl CliprdrServerFactory for Fabrica {}

struct Recebimento {
    remetente: Remetente,
    texto: Texto,
    /// Pedidos sem resposta; só a resposta do mais novo vale.
    pendentes: u32,
    ha_texto: bool,
}

/// Nunca mostra o texto copiado.
impl std::fmt::Debug for Recebimento {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recebimento")
            .field("pendentes", &self.pendentes)
            .finish_non_exhaustive()
    }
}

impl Drop for Recebimento {
    fn drop(&mut self) {
        travar(&self.texto).take();
    }
}

ironrdp_core::impl_as_any!(Recebimento);

impl CliprdrBackend for Recebimento {
    fn temporary_directory(&self) -> &str {
        ""
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES
    }

    fn on_ready(&mut self) {}

    fn on_request_format_list(&mut self) {}

    fn on_process_negotiated_capabilities(&mut self, _capabilities: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, formatos: &[ClipboardFormat]) {
        travar(&self.texto).take();
        self.ha_texto = formatos.iter().any(|f| f.id == ClipboardFormatId::CF_UNICODETEXT);
        if !self.ha_texto {
            return;
        }
        let pedido = ClipboardMessage::SendInitiatePaste(ClipboardFormatId::CF_UNICODETEXT);
        if travar(&self.remetente)
            .as_ref()
            .is_some_and(|r| r.send(ServerEvent::Clipboard(pedido)).is_ok())
        {
            self.pendentes += 1;
        }
    }

    fn on_format_data_request(&mut self, _request: FormatDataRequest) {}

    fn on_format_data_response(&mut self, resposta: FormatDataResponse<'_>) {
        self.pendentes = self.pendentes.saturating_sub(1);
        if self.pendentes != 0 || !self.ha_texto || resposta.is_error() {
            return;
        }
        // UTF-16 ocupa no máximo o dobro do limite em UTF-8.
        let texto = (resposta.data().len() <= 2 * TEXTO_MAXIMO + 2)
            .then(|| resposta.to_unicode_string().ok())
            .flatten()
            .map(|t| t.trim_end_matches('\0').to_owned());
        match texto {
            Some(texto) if texto.len() <= TEXTO_MAXIMO => {
                *travar(&self.texto) = (!texto.is_empty()).then_some(texto);
            }
            _ => warn!(
                limite = TEXTO_MAXIMO,
                "texto copiado grande demais ou inválido: ignorado"
            ),
        }
    }

    fn on_file_contents_request(&mut self, _request: FileContentsRequest) {}

    fn on_file_contents_response(&mut self, _response: FileContentsResponse<'_>) {}

    fn on_lock(&mut self, _data_id: LockDataId) {}

    fn on_unlock(&mut self, _data_id: LockDataId) {}
}
