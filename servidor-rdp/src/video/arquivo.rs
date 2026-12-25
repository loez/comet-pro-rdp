//! Arquivo H.264 em laço, para testes. Exige delimitadores (AUD) entre quadros.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context as _, ensure};
use ironrdp_egfx::annex_b::AccessUnit;
use tokio::sync::mpsc;

use super::{FILA, FluxoVideo, FonteVideo, PedidoIdr, Quadro};

pub struct Arquivo {
    caminho: PathBuf,
    largura: u16,
    altura: u16,
    quadros_por_segundo: u32,
}

impl Arquivo {
    pub fn novo(caminho: &Path, largura: u16, altura: u16, quadros_por_segundo: u32) -> Self {
        Self {
            caminho: caminho.to_owned(),
            largura,
            altura,
            quadros_por_segundo,
        }
    }
}

impl FonteVideo for Arquivo {
    fn abrir(&self) -> anyhow::Result<FluxoVideo> {
        let dados = std::fs::read(&self.caminho)
            .with_context(|| format!("lendo {}", self.caminho.display()))?;
        let quadros: Vec<Quadro> = separar_quadros(&dados)
            .into_iter()
            .map(|q| Quadro {
                dados: q.to_vec(),
                idr: AccessUnit::parse(q).is_idr(),
                largura: self.largura,
                altura: self.altura,
            })
            .collect();
        ensure!(
            quadros.first().is_some_and(|q| q.idr),
            "o arquivo precisa começar por um IDR e ter AUD"
        );

        let (envio, recepcao) = mpsc::channel(FILA);
        let intervalo = Duration::from_secs(1) / self.quadros_por_segundo;
        std::thread::spawn(move || {
            let mut proximo = Instant::now();
            let mut esperando_idr = false;
            for quadro in quadros.iter().cycle() {
                proximo += intervalo;
                std::thread::sleep(proximo.saturating_duration_since(Instant::now()));
                if esperando_idr && !quadro.idr {
                    continue;
                }
                match envio.try_send(quadro.clone()) {
                    Ok(()) => esperando_idr = false,
                    Err(mpsc::error::TrySendError::Full(_)) => esperando_idr = true,
                    Err(mpsc::error::TrySendError::Closed(_)) => return,
                }
            }
        });
        Ok(FluxoVideo {
            quadros: recepcao,
            idr: PedidoIdr::default(),
        })
    }
}

/// Corta o fluxo em cada NAL do tipo 9 (delimitador de unidade de acesso).
fn separar_quadros(dados: &[u8]) -> Vec<&[u8]> {
    let mut inicios = Vec::new();
    let mut i = 0;
    while i + 3 < dados.len() {
        if dados[i..i + 3] == [0, 0, 1] && dados[i + 3] & 0x1f == 9 {
            // Inclui o zero extra dos códigos de início de quatro bytes.
            inicios.push(if i > 0 && dados[i - 1] == 0 { i - 1 } else { i });
            i += 4;
        } else {
            i += 1;
        }
    }
    let fins = inicios.iter().skip(1).copied().chain([dados.len()]);
    inicios
        .iter()
        .zip(fins)
        .map(|(&a, b)| &dados[a..b])
        .collect()
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn separa_nos_delimitadores() {
        let fluxo = [
            0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 0x65, 1, 0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 0x41, 2,
        ];
        let quadros = separar_quadros(&fluxo);
        assert_eq!(quadros.len(), 2);
        assert_eq!(quadros[0], &fluxo[..11]);
        assert_eq!(quadros[1], &fluxo[11..]);
    }
}
