use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};

use tokio::sync::watch;

use crate::trafego::Trafego;

/// Tamanho atual da área de trabalho, compartilhado entre o vídeo e a entrada.
#[derive(Clone, Debug)]
pub struct Dimensoes(Arc<AtomicU32>);

impl Dimensoes {
    pub fn nova(largura: u16, altura: u16) -> Self {
        let d = Self(Arc::default());
        d.definir(largura, altura);
        d
    }

    pub fn definir(&self, largura: u16, altura: u16) {
        self.0.store(
            u32::from(largura) << 16 | u32::from(altura),
            Ordering::Relaxed,
        );
    }

    /// (largura, altura)
    pub fn obter(&self) -> (u16, u16) {
        let v = self.0.load(Ordering::Relaxed);
        ((v >> 16) as u16, v as u16)
    }
}

/// O que a sessão de vídeo e a do kvmd trocam entre si.
#[derive(Clone, Debug, Default)]
pub struct EstadoVideo {
    /// O kvmd informa que não há sinal de vídeo (ou que o streamer parou).
    pub sem_sinal: Arc<AtomicBool>,
    /// Taxa pedida pelo controle adaptativo, em kbit/s. `None`: a configurada.
    pub taxa: Arc<watch::Sender<Option<u32>>>,
    /// O enlace com o cliente da conexão atual.
    pub enlace: Arc<Mutex<Weak<Trafego>>>,
}
