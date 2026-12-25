//! Área de transferência do cliente, digitada no computador controlado.
//!
//! Só do cliente para o alvo: o texto copiado fica guardado e é digitado
//! quando o usuário aperta Ctrl+Alt+Insert (ou Ctrl+Alt+Shift+V). Apertar de
//! novo durante a digitação a cancela.
//!
//! Com `colar = ctrl-v`, o texto conta como cópia nova do cliente, colada pelo
//! Ctrl+V, só quando difere do texto anterior e não é o primeiro anúncio da
//! conexão (o que já estava copiado).

use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::{Arc, Mutex, MutexGuard};

use ironrdp_cliprdr::backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory};
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
};
use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};
use ironrdp_server::{CliprdrServerFactory, ServerEvent, ServerEventSender};
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::kvmd::Kvmd;

/// Textos maiores são recusados inteiros, para não digitar pela metade.
const TEXTO_MAXIMO: usize = 4096;

type Remetente = Arc<Mutex<Option<UnboundedSender<ServerEvent>>>>;
type Texto = Arc<Mutex<Option<Guardado>>>;
/// Resumo do último texto recebido, que sobrevive à reconexão.
type Visto = Arc<Mutex<Option<u64>>>;

fn travar<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Guardado {
    Texto(String),
    /// Passa do limite: não é digitado, mas o Ctrl+V não vai para o alvo.
    Grande,
}

struct FimDaColagem(Kvmd);

impl Drop for FimDaColagem {
    fn drop(&mut self) {
        self.0.fim_da_colagem();
    }
}

struct Fabrica {
    kvmd: Kvmd,
    remetente: Remetente,
    texto: Texto,
    visto: Visto,
}

pub fn fabrica(kvmd: Kvmd) -> Option<Box<dyn CliprdrServerFactory>> {
    let texto = Texto::default();
    let (guardado, destino) = (Arc::clone(&texto), kvmd.clone());
    // A colagem em curso. Abortar a tarefa fecha o pedido HTTP, e o kvmd para
    // de digitar.
    let colagem = Mutex::new(None::<JoinHandle<()>>);
    kvmd.ao_pedir_colagem(Arc::new(move || {
        let mut colagem = travar(&colagem);
        if let Some(anterior) = colagem.take().filter(|t| !t.is_finished()) {
            anterior.abort();
            destino.fim_da_colagem();
            info!("colagem cancelada");
            return;
        }
        let fim = FimDaColagem(destino.clone());
        let texto = match travar(&guardado).clone() {
            Some(Guardado::Texto(texto)) => texto,
            Some(Guardado::Grande) => {
                warn!(
                    limite = TEXTO_MAXIMO,
                    "texto copiado passa do limite: nada colado"
                );
                return;
            }
            None => {
                debug!("atalho de colar sem texto copiado");
                return;
            }
        };
        *colagem = Some(tokio::spawn(async move {
            if let Err(erro) = fim.0.digitar(&texto).await {
                warn!(erro = %format_args!("{erro:#}"), "falha ao digitar o texto copiado");
            }
        }));
    }));
    Some(Box::new(Fabrica {
        kvmd,
        remetente: Remetente::default(),
        texto,
        visto: Visto::default(),
    }))
}

impl ServerEventSender for Fabrica {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        // O construtor do servidor entrega o remetente aqui; aproveita para
        // encerrar a sessão RDP quando o kvmd cair. `Disconnect` é ignorado
        // sem cliente conectado, ao contrário de `Quit`, que pararia o servidor.
        let remetente = sender.clone();
        self.kvmd.ao_cair(Arc::new(move || {
            let motivo =
                ErrorInfo::ProtocolIndependentCode(ProtocolIndependentCode::RpcInitiatedDisconnect);
            let _ = remetente.send(ServerEvent::Disconnect(motivo));
        }));
        *travar(&self.remetente) = Some(sender);
    }
}

impl CliprdrBackendFactory for Fabrica {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        travar(&self.texto).take();
        self.kvmd.marcar_copia_do_cliente(false);
        Box::new(Recebimento {
            kvmd: self.kvmd.clone(),
            visto: Arc::clone(&self.visto),
            anunciado: false,
            inicial: false,
            remetente: Arc::clone(&self.remetente),
            texto: Arc::clone(&self.texto),
            pendentes: 0,
            ha_texto: false,
        })
    }
}

impl CliprdrServerFactory for Fabrica {}

struct Recebimento {
    kvmd: Kvmd,
    visto: Visto,
    /// A conexão já recebeu algum anúncio, com ou sem texto.
    anunciado: bool,
    /// O anúncio em curso é o primeiro da conexão: o que já estava copiado.
    inicial: bool,
    remetente: Remetente,
    texto: Texto,
    /// Pedidos sem resposta; só a resposta do mais novo vale.
    pendentes: u32,
    ha_texto: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Recusa {
    Grande,
    Invalido,
}

fn ler_texto(resposta: &FormatDataResponse<'_>) -> Result<String, Recusa> {
    // UTF-16 ocupa no máximo o dobro do limite em UTF-8.
    if resposta.data().len() > 2 * TEXTO_MAXIMO + 2 {
        return Err(Recusa::Grande);
    }
    let texto = resposta.to_unicode_string().map_err(|_| Recusa::Invalido)?;
    let texto = texto.trim_end_matches('\0');
    if texto.len() > TEXTO_MAXIMO {
        return Err(Recusa::Grande);
    }
    Ok(texto.to_owned())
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

    fn on_process_negotiated_capabilities(
        &mut self,
        _capabilities: ClipboardGeneralCapabilityFlags,
    ) {
    }

    fn on_remote_copy(&mut self, formatos: &[ClipboardFormat]) {
        travar(&self.texto).take();
        self.inicial = !std::mem::replace(&mut self.anunciado, true);
        self.ha_texto = formatos
            .iter()
            .any(|f| f.id == ClipboardFormatId::CF_UNICODETEXT);
        // Imagem ou arquivo não se digita: o Ctrl+V volta a ir para o alvo.
        // Com texto, o sinalizador só muda quando ele chegar, porque pode ser o
        // mesmo de antes; um Ctrl+V nesse intervalo não cola o texto velho.
        if !self.ha_texto {
            self.kvmd.marcar_copia_do_cliente(false);
            return;
        }
        let pedido = ClipboardMessage::SendInitiatePaste(ClipboardFormatId::CF_UNICODETEXT);
        if travar(&self.remetente)
            .as_ref()
            .is_some_and(|r| r.send(ServerEvent::Clipboard(pedido)).is_ok())
        {
            self.pendentes += 1;
        } else {
            self.kvmd.marcar_copia_do_cliente(false);
        }
    }

    fn on_format_data_request(&mut self, _request: FormatDataRequest) {}

    fn on_format_data_response(&mut self, resposta: FormatDataResponse<'_>) {
        self.pendentes = self.pendentes.saturating_sub(1);
        if self.pendentes != 0 || !self.ha_texto {
            return;
        }
        let lido = (!resposta.is_error()).then(|| ler_texto(&resposta));
        let mut resumo = DefaultHasher::new();
        let guardado = match lido {
            Some(Ok(texto)) if !texto.is_empty() => {
                texto.hash(&mut resumo);
                Guardado::Texto(texto)
            }
            Some(Err(Recusa::Grande)) => {
                warn!(
                    limite = TEXTO_MAXIMO,
                    "texto copiado passa do limite: ignorado por inteiro"
                );
                resposta.data().hash(&mut resumo);
                Guardado::Grande
            }
            outro => {
                if let Some(Err(Recusa::Invalido)) = outro {
                    warn!("texto copiado inválido: ignorado");
                }
                self.kvmd.marcar_copia_do_cliente(false);
                return;
            }
        };
        let resumo = resumo.finish();
        let repetido = travar(&self.visto).replace(resumo) == Some(resumo);
        *travar(&self.texto) = Some(guardado);
        // O mesmo texto reanunciado não passa na frente do que foi copiado no
        // alvo: o sinalizador fica como estava.
        if !repetido && !self.inicial {
            self.kvmd.marcar_copia_do_cliente(true);
        }
    }

    fn on_file_contents_request(&mut self, _request: FileContentsRequest) {}

    fn on_file_contents_response(&mut self, _response: FileContentsResponse<'_>) {}

    fn on_lock(&mut self, _data_id: LockDataId) {}

    fn on_unlock(&mut self, _data_id: LockDataId) {}
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn limite_do_texto() {
        let ler = |texto: &str| ler_texto(&FormatDataResponse::new_unicode_string(texto));
        let no_limite = "a".repeat(TEXTO_MAXIMO);
        assert_eq!(ler(&no_limite), Ok(no_limite.clone()));
        assert_eq!(ler(&(no_limite + "a")), Err(Recusa::Grande));
        // Cabe em UTF-16, mas passa do limite em UTF-8.
        assert_eq!(ler(&"€".repeat(TEXTO_MAXIMO / 2)), Err(Recusa::Grande));
        assert_eq!(ler(&"a".repeat(3 * TEXTO_MAXIMO)), Err(Recusa::Grande));
    }

    /// Uma conexão nova, ligada a um cliente de mentira.
    fn conexao(fabrica: &mut Box<dyn CliprdrServerFactory>) -> Box<dyn CliprdrBackend> {
        let (remetente, receptor) = tokio::sync::mpsc::unbounded_channel();
        // O canal fica aberto até o fim do teste.
        std::mem::forget(receptor);
        fabrica.set_sender(remetente);
        fabrica.build_cliprdr_backend()
    }

    fn copiar(conexao: &mut Box<dyn CliprdrBackend>, texto: &str) {
        conexao.on_remote_copy(&[ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)]);
        conexao.on_format_data_response(FormatDataResponse::new_unicode_string(texto));
    }

    fn kvmd() -> Kvmd {
        let opcoes = crate::kvmd::OpcoesEntrada {
            rolagem: 4,
            bitrate: 0,
            zero_delay: true,
            teclado: Default::default(),
            teclado_auto: false,
            colar_ctrl_v: true,
        };
        Kvmd::novo(None, crate::comum::Dimensoes::nova(1920, 1080), opcoes)
    }

    #[test]
    fn mesmo_texto_reanunciado_nao_muda_o_sinalizador() {
        let kvmd = kvmd();
        let mut fabrica = fabrica(kvmd.clone()).unwrap();
        let mut c = conexao(&mut fabrica);
        c.on_remote_copy(&[]);
        copiar(&mut c, "a");
        assert!(kvmd.copia_e_do_cliente());
        // Reanunciado, continua valendo, inclusive antes de o texto chegar.
        c.on_remote_copy(&[ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)]);
        assert!(kvmd.copia_e_do_cliente());
        c.on_format_data_response(FormatDataResponse::new_unicode_string("a"));
        assert!(kvmd.copia_e_do_cliente());
        // Depois de um Ctrl+C no alvo, continua sendo do alvo.
        kvmd.marcar_copia_do_cliente(false);
        copiar(&mut c, "a");
        assert!(!kvmd.copia_e_do_cliente());
        copiar(&mut c, "b");
        assert!(kvmd.copia_e_do_cliente());
        // Imagem ou arquivo.
        c.on_remote_copy(&[]);
        assert!(!kvmd.copia_e_do_cliente());
    }

    #[test]
    fn primeiro_anuncio_da_conexao_so_e_guardado() {
        let kvmd = kvmd();
        let mut fabrica = fabrica(kvmd.clone()).unwrap();
        let mut c = conexao(&mut fabrica);
        copiar(&mut c, "antigo");
        assert!(!kvmd.copia_e_do_cliente());
        // Recopiar o mesmo texto também não conta.
        copiar(&mut c, "antigo");
        assert!(!kvmd.copia_e_do_cliente());
        copiar(&mut c, "novo");
        assert!(kvmd.copia_e_do_cliente());
        drop(c);
        // Um primeiro anúncio sem texto encerra o "primeiro".
        let mut c = conexao(&mut fabrica);
        assert!(!kvmd.copia_e_do_cliente());
        c.on_remote_copy(&[]);
        copiar(&mut c, "outro");
        assert!(kvmd.copia_e_do_cliente());
    }

    #[test]
    fn texto_grande_nao_deixa_o_ctrl_v_ir_para_o_alvo() {
        let kvmd = kvmd();
        let mut fabrica = fabrica(kvmd.clone()).unwrap();
        let mut c = conexao(&mut fabrica);
        c.on_remote_copy(&[]);
        copiar(&mut c, &"a".repeat(TEXTO_MAXIMO + 1));
        assert!(kvmd.copia_e_do_cliente());
        // Muito maior, recusado antes de decodificar.
        kvmd.marcar_copia_do_cliente(false);
        copiar(&mut c, &"b".repeat(3 * TEXTO_MAXIMO));
        assert!(kvmd.copia_e_do_cliente());
    }
}
