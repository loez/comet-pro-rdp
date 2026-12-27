//! A imagem de "sem sinal", pronta em H.264: o servidor não codifica vídeo.
//! É gerada por `scripts/gerar-aviso.py`.

use ironrdp_egfx::annex_b::AccessUnit;

use super::Quadro;

const DADOS: &[u8] = include_bytes!("aviso.h264");
const LARGURA: u16 = 1920;
const ALTURA: u16 = 1080;
/// Delimitador de unidade de acesso (NAL 9), que começa cada quadro.
const DELIMITADOR: [u8; 5] = [0, 0, 0, 1, 9];

/// Os quadros do aviso, todos IDR com SPS e PPS. São mais de um para o caso de o
/// decodificador do cliente só exibir um quadro quando chega o seguinte.
pub fn quadros() -> impl Iterator<Item = Quadro> {
    let inicios: Vec<usize> = DADOS
        .windows(DELIMITADOR.len())
        .enumerate()
        .filter_map(|(i, j)| (j == DELIMITADOR).then_some(i))
        .collect();
    let fins: Vec<usize> = inicios
        .iter()
        .skip(1)
        .copied()
        .chain([DADOS.len()])
        .collect();
    inicios.into_iter().zip(fins).map(|(inicio, fim)| {
        let dados = DADOS[inicio..fim].to_vec();
        let idr = AccessUnit::parse(&dados).is_idr();
        Quadro {
            dados,
            idr,
            largura: LARGURA,
            altura: ALTURA,
        }
    })
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn sao_dois_idr_completos() {
        let quadros: Vec<Quadro> = quadros().collect();
        assert_eq!(quadros.len(), 2);
        for quadro in &quadros {
            let unidade = AccessUnit::parse(&quadro.dados);
            assert!(quadro.idr && unidade.is_idr());
            assert!(!unidade.sps.is_empty() && !unidade.pps.is_empty());
        }
    }
}
