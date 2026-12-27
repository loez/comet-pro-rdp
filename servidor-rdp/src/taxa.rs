//! Bitrate adaptativo: quando a rede não dá conta, pede menos ao codificador, e
//! devolve aos poucos quando ela volta a dar.
//!
//! O sinal é a fila de envio: um quadro que venceu nela, ou que passou a esperar
//! muito até caber na janela. Um RTT alto, mas estável, não conta: a janela já
//! o acomoda.

use std::time::{Duration, Instant};

/// De quanto em quanto tempo a fila é avaliada.
const INTERVALO: Duration = Duration::from_secs(1);
/// Espera média na fila, no intervalo, que já indica rede sem folga.
const ESPERA_ALTA: Duration = Duration::from_millis(100);
/// Depois de baixar, tempo para o codificador aplicar e a fila escoar.
const ENTRE_REDUCOES: Duration = Duration::from_secs(3);
/// Tempo sem sinal de congestionamento para subir um degrau.
const ANTES_DE_SUBIR: Duration = Duration::from_secs(10);
/// Piso: o padrão de fábrica do Comet, em kbit/s.
const MINIMA: u32 = 2000;

#[derive(Debug)]
pub struct Adaptacao {
    maxima: u32,
    atual: u32,
    avaliado: Instant,
    /// Última mudança ou último sinal de congestionamento.
    mexido: Instant,
    reduzido: Option<Instant>,
    descartes: u32,
    enviados: u32,
    espera: Duration,
}

impl Adaptacao {
    pub fn nova(maxima: u32, agora: Instant) -> Self {
        Self {
            maxima,
            atual: maxima,
            avaliado: agora,
            mexido: agora,
            reduzido: None,
            descartes: 0,
            enviados: 0,
            espera: Duration::ZERO,
        }
    }

    pub fn atual(&self) -> u32 {
        self.atual
    }

    /// Um quadro saiu depois de esperar `espera` na fila.
    pub fn enviado(&mut self, espera: Duration) {
        self.enviados += 1;
        self.espera += espera;
    }

    /// Quadros foram descartados por não saírem a tempo.
    pub fn descartou(&mut self) {
        self.descartes += 1;
    }

    /// Esquece o intervalo em curso.
    pub fn zerar(&mut self) {
        (self.descartes, self.enviados, self.espera) = (0, 0, Duration::ZERO);
    }

    /// A taxa nova, quando é hora de mudar.
    pub fn avaliar(&mut self, agora: Instant) -> Option<u32> {
        if agora.saturating_duration_since(self.avaliado) < INTERVALO {
            return None;
        }
        self.avaliado = agora;
        let congestionada = self.descartes > 0
            || self
                .espera
                .checked_div(self.enviados)
                .is_some_and(|media| media > ESPERA_ALTA);
        self.zerar();
        let minima = MINIMA.min(self.maxima);
        let nova = if congestionada {
            self.mexido = agora;
            if self
                .reduzido
                .is_some_and(|r| agora.saturating_duration_since(r) < ENTRE_REDUCOES)
            {
                return None;
            }
            self.reduzido = Some(agora);
            (self.atual / 10 * 7).max(minima)
        } else if agora.saturating_duration_since(self.mexido) >= ANTES_DE_SUBIR {
            self.mexido = agora;
            (self.atual + self.maxima / 10).min(self.maxima)
        } else {
            return None;
        };
        (nova != self.atual).then(|| {
            self.atual = nova;
            nova
        })
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn baixa_no_congestionamento_e_volta_devagar() {
        let (t, s) = (Instant::now(), Duration::from_secs);
        let mut a = Adaptacao::nova(20_000, t);
        a.descartou();
        assert_eq!(a.avaliar(t + s(1)), Some(14_000));
        // Ainda escoando: não baixa de novo tão cedo.
        a.descartou();
        assert_eq!(a.avaliar(t + s(2)), None);
        a.enviado(Duration::from_millis(300));
        assert_eq!(a.avaliar(t + s(4)), Some(9800));
        for i in 5..14 {
            a.enviado(Duration::from_millis(5));
            assert_eq!(a.avaliar(t + s(i)), None, "{i}");
        }
        assert_eq!(a.avaliar(t + s(14)), Some(11_800));
        for i in 15..80 {
            a.avaliar(t + s(i));
        }
        assert_eq!(a.atual(), 20_000);
    }

    #[test]
    fn respeita_o_piso_e_o_teto() {
        let (t, s) = (Instant::now(), Duration::from_secs);
        let mut a = Adaptacao::nova(20_000, t);
        for i in 1..60 {
            a.descartou();
            a.avaliar(t + s(i));
        }
        assert_eq!(a.atual(), MINIMA);
        // Um teto abaixo do piso nunca é ultrapassado.
        let mut baixa = Adaptacao::nova(1000, t);
        baixa.descartou();
        assert_eq!(baixa.avaliar(t + s(1)), None);
        assert_eq!(baixa.atual(), 1000);
    }
}
