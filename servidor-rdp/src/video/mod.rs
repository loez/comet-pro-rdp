//! Fontes de vídeo. Uma fonte empurra quadros H.264 (Annex B, um quadro por
//! mensagem) e aceita pedido de quadro-chave (IDR).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::mpsc;

pub mod arquivo;
pub mod aviso;
pub mod memsink;

/// Capacidade do canal entre a fonte e a sessão.
pub const FILA: usize = 8;

#[derive(Debug, Clone)]
pub struct Quadro {
    pub dados: Vec<u8>,
    pub idr: bool,
    pub largura: u16,
    pub altura: u16,
}

/// Sinaliza à fonte que a sessão precisa de um IDR.
#[derive(Debug, Clone, Default)]
pub struct PedidoIdr(Arc<AtomicBool>);

impl PedidoIdr {
    pub fn pedir(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Lê e limpa o pedido.
    pub fn tomar(&self) -> bool {
        self.0.swap(false, Ordering::AcqRel)
    }
}

/// Fluxo aberto por uma fonte. Soltar o receptor encerra o produtor.
///
/// Contrato: a fonte nunca entrega um quadro P depois de um buraco. Se perder
/// um quadro (canal cheio, leitura atrasada), ela descarta até o próximo IDR.
pub struct FluxoVideo {
    pub quadros: mpsc::Receiver<Quadro>,
    pub idr: PedidoIdr,
}

pub trait FonteVideo: Send + Sync {
    fn abrir(&self) -> anyhow::Result<FluxoVideo>;
}
