//! Áudio (rdpsnd): PCM lido da saída padrão de um comando (no Comet, `arecord`).

use std::process::Stdio;

use ironrdp_rdpsnd::pdu::{AudioFormat, WaveFormat};
use ironrdp_rdpsnd::server::{NegotiatedFormat, RdpsndError, RdpsndServerHandler, RdpsndServerMessage};
use ironrdp_server::{ServerEvent, ServerEventSender, SoundServerFactory};
use tokio::io::AsyncReadExt as _;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;
use tracing::{info, warn};

const TAXA: u32 = 48_000;
const CANAIS: u16 = 2;
/// 20 ms de PCM estéreo de 16 bits.
const BLOCO: usize = (TAXA as usize / 50) * CANAIS as usize * 2;

pub struct Audio {
    comando: Vec<String>,
    remetente: Option<UnboundedSender<ServerEvent>>,
}

impl Audio {
    /// `comando` deve escrever s16le, 48 kHz, estéreo na saída padrão.
    pub fn novo(comando: Vec<String>) -> Self {
        Self { comando, remetente: None }
    }
}

impl ServerEventSender for Audio {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        self.remetente = Some(sender);
    }
}

impl SoundServerFactory for Audio {
    fn build_backend(&self) -> Box<dyn RdpsndServerHandler> {
        Box::new(self.reproducao())
    }
}

impl Audio {
    fn reproducao(&self) -> Reproducao {
        Reproducao {
            comando: self.comando.clone(),
            remetente: self.remetente.clone(),
            formatos: vec![AudioFormat {
                format: WaveFormat::PCM,
                n_channels: CANAIS,
                n_samples_per_sec: TAXA,
                n_avg_bytes_per_sec: TAXA * u32::from(CANAIS) * 2,
                n_block_align: CANAIS * 2,
                bits_per_sample: 16,
                data: None,
            }],
            tarefa: None,
        }
    }
}

#[derive(Debug)]
struct Reproducao {
    comando: Vec<String>,
    remetente: Option<UnboundedSender<ServerEvent>>,
    formatos: Vec<AudioFormat>,
    tarefa: Option<JoinHandle<()>>,
}

impl RdpsndServerHandler for Reproducao {
    fn get_formats(&self) -> &[AudioFormat] {
        &self.formatos
    }

    fn choose_format<'a>(&mut self, common: &'a [NegotiatedFormat]) -> Option<&'a NegotiatedFormat> {
        common.first()
    }

    fn start(&mut self, _format: &NegotiatedFormat) -> Result<(), Box<dyn RdpsndError>> {
        self.capturar();
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(tarefa) = self.tarefa.take() {
            tarefa.abort();
        }
    }
}

impl Reproducao {
    fn capturar(&mut self) {
        self.stop();
        let (Some(remetente), Some((programa, args))) = (self.remetente.clone(), self.comando.split_first()) else {
            return;
        };
        let filho = tokio::process::Command::new(programa)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        let mut filho = match filho {
            Ok(filho) => filho,
            Err(erro) => {
                warn!(%erro, programa, "áudio indisponível");
                return;
            }
        };
        let saida = filho.stdout.take();
        self.tarefa = Some(tokio::spawn(async move {
            // A tarefa é dona do processo: ele morre junto com ela, não antes.
            let _filho = filho;
            let Some(mut saida) = saida else { return };
            let mut bloco = vec![0; BLOCO];
            let mut tempo: u32 = 0;
            info!("áudio iniciado");
            while saida.read_exact(&mut bloco).await.is_ok() {
                let onda = RdpsndServerMessage::Wave(bloco.clone(), tempo);
                if remetente.send(ServerEvent::Rdpsnd(onda)).is_err() {
                    break;
                }
                tempo = tempo.wrapping_add(20);
            }
            info!("áudio encerrado");
        }));
    }
}

impl Drop for Reproducao {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[tokio::test]
    async fn o_comando_fica_vivo_e_envia_blocos() {
        let (envio, mut recepcao) = tokio::sync::mpsc::unbounded_channel();
        let comando = ["sh", "-c", "sleep 0.2; head -c 7680 /dev/zero; sleep 5"];
        let mut audio = Audio::novo(comando.iter().map(|s| (*s).to_owned()).collect());
        audio.set_sender(envio);
        let mut reproducao = audio.reproducao();
        reproducao.capturar();
        for _ in 0..2 {
            let evento = tokio::time::timeout(std::time::Duration::from_secs(3), recepcao.recv()).await;
            assert!(matches!(evento, Ok(Some(ServerEvent::Rdpsnd(RdpsndServerMessage::Wave(b, _)))) if b.len() == BLOCO));
        }
        reproducao.stop();
    }
}
