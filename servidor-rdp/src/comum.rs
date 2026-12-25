use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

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
