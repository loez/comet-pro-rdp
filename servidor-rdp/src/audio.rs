//! Áudio (rdpsnd): PCM lido da saída padrão de um comando (no Comet, `arecord`).

use std::process::Stdio;
use std::time::{Duration, Instant};

use ironrdp_rdpsnd::pdu::{AudioFormat, WaveFormat};
use ironrdp_rdpsnd::server::{
    NegotiatedFormat, RdpsndError, RdpsndServerHandler, RdpsndServerMessage,
};
use ironrdp_server::{ServerEvent, ServerEventSender, SoundServerFactory};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, BufReader};
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;
use tracing::{info, warn};

const TAXA: u32 = 48_000;
const CANAIS: u16 = 2;
/// 20 ms de PCM estéreo de 16 bits.
const BLOCO: usize = (TAXA as usize / 50) * CANAIS as usize * 2;
/// Espera antes de reiniciar o comando; dobra a cada falha, até o teto.
const ESPERA_INICIAL: Duration = Duration::from_secs(1);
const ESPERA_MAXIMA: Duration = Duration::from_secs(30);
/// Um comando que durou isto volta à espera inicial.
const EXECUCAO_ESTAVEL: Duration = Duration::from_secs(60);
/// Linhas do stderr registradas por execução; o resto só é descartado.
const LINHAS_DE_ERRO: usize = 10;

pub struct Audio {
    comando: Vec<String>,
    remetente: Option<UnboundedSender<ServerEvent>>,
}

impl Audio {
    /// `comando` deve escrever s16le, 48 kHz, estéreo na saída padrão.
    pub fn novo(comando: Vec<String>) -> Self {
        Self {
            comando,
            remetente: None,
        }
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

    fn choose_format<'a>(
        &mut self,
        common: &'a [NegotiatedFormat],
    ) -> Option<&'a NegotiatedFormat> {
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
        let (Some(remetente), Some((programa, args))) =
            (self.remetente.clone(), self.comando.split_first())
        else {
            return;
        };
        let (programa, args) = (programa.clone(), args.to_vec());
        // Abortar a tarefa encerra o processo (`kill_on_drop`).
        self.tarefa = Some(tokio::spawn(manter_captura(programa, args, remetente)));
    }
}

/// Roda o comando e o reinicia quando ele acaba, até a sessão terminar.
async fn manter_captura(
    programa: String,
    args: Vec<String>,
    remetente: UnboundedSender<ServerEvent>,
) {
    let mut espera = ESPERA_INICIAL;
    let mut tempo: u32 = 0;
    while !remetente.is_closed() {
        let inicio = Instant::now();
        let filho = tokio::process::Command::new(&programa)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        match filho {
            Ok(mut filho) => {
                info!("áudio iniciado");
                let (Some(saida), Some(erros)) = (filho.stdout.take(), filho.stderr.take()) else {
                    return;
                };
                // O stderr é lido à parte, para o comando nunca travar escrevendo nele.
                let registro = tokio::spawn(registrar_erros(erros, programa.clone()));
                enviar_blocos(saida, &remetente, &mut tempo).await;
                if remetente.is_closed() {
                    return;
                }
                let _ = filho.start_kill();
                // Deixa as últimas linhas saírem antes do aviso de fim. Um neto pode
                // segurar o stderr aberto: não espera para sempre.
                let _ = tokio::time::timeout(Duration::from_millis(500), registro).await;
                match filho.wait().await {
                    Ok(estado) => warn!(%estado, "o comando de áudio terminou"),
                    Err(erro) => warn!(%erro, "o comando de áudio terminou"),
                }
            }
            Err(erro) => warn!(%erro, programa, "áudio indisponível"),
        }
        if inicio.elapsed() >= EXECUCAO_ESTAVEL {
            espera = ESPERA_INICIAL;
        }
        tokio::time::sleep(espera).await;
        espera = (espera * 2).min(ESPERA_MAXIMA);
    }
}

async fn enviar_blocos(
    mut saida: impl AsyncRead + Unpin,
    remetente: &UnboundedSender<ServerEvent>,
    tempo: &mut u32,
) {
    let mut bloco = vec![0; BLOCO];
    while saida.read_exact(&mut bloco).await.is_ok() {
        let onda = RdpsndServerMessage::Wave(bloco.clone(), *tempo);
        if remetente.send(ServerEvent::Rdpsnd(onda)).is_err() {
            break;
        }
        *tempo = tempo.wrapping_add(20);
    }
}

async fn registrar_erros(erros: impl AsyncRead + Unpin, programa: String) {
    let mut leitor = BufReader::new(erros);
    let mut linha = Vec::new();
    let mut linhas = 0;
    // Em bytes: a mensagem pode vir no idioma e na codificação do sistema.
    while matches!(leitor.read_until(b'\n', &mut linha).await, Ok(1..)) {
        if linhas < LINHAS_DE_ERRO {
            warn!(programa, erro = %String::from_utf8_lossy(&linha).trim_end(), "stderr do comando de áudio");
        }
        linhas += 1;
        linha.clear();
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
            let evento =
                tokio::time::timeout(std::time::Duration::from_secs(3), recepcao.recv()).await;
            assert!(
                matches!(evento, Ok(Some(ServerEvent::Rdpsnd(RdpsndServerMessage::Wave(b, _)))) if b.len() == BLOCO)
            );
        }
        reproducao.stop();
    }

    #[tokio::test]
    async fn comando_que_morre_e_reiniciado() {
        let (envio, mut recepcao) = tokio::sync::mpsc::unbounded_channel();
        // Um bloco de silêncio, uma linha no stderr e fim.
        let comando = [
            "sh",
            "-c",
            "echo quebrou >&2; head -c 3840 /dev/zero; exit 1",
        ];
        let mut audio = Audio::novo(comando.iter().map(|s| (*s).to_owned()).collect());
        audio.set_sender(envio);
        let mut reproducao = audio.reproducao();
        let inicio = std::time::Instant::now();
        reproducao.capturar();
        for esperado in [0, 20] {
            let evento = tokio::time::timeout(Duration::from_secs(5), recepcao.recv()).await;
            assert!(
                matches!(evento, Ok(Some(ServerEvent::Rdpsnd(RdpsndServerMessage::Wave(_, t)))) if t == esperado)
            );
        }
        assert!(inicio.elapsed() >= ESPERA_INICIAL);
        reproducao.stop();
    }
}
