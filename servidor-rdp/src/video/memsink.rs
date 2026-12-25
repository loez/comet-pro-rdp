//! Leitura direta da memória compartilhada `kvmd::ustreamer::h264`.
//!
//! Protocolo do memsink versão 8 do ustreamer, na variante do firmware da GL
//! (RM10 1.10.3): os instantes são `double`, não `long double`, e a versão 8 não
//! é a do código público atual (11). Os offsets abaixo foram lidos da
//! desmontagem de `ustreamer` e `ustreamer-dump`, e o vídeo funcionou no aparelho.
//! Protocolo original: <https://github.com/pikvm/ustreamer> (GPL-3.0).
//!
//! A sincronização é um `flock` no descritor do arquivo. Todo instante é
//! `CLOCK_MONOTONIC` em segundos: com outro relógio o `ustreamer` considera o
//! cliente morto (TTL de 10 s) e para de codificar.
//!
//! O cabeçalho não tem número de sequência (`id` deriva do relógio), então a
//! perda de quadro é detectada pelo `frame_num` do H.264 (ver [`Filtro`]).

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use super::{FILA, FluxoVideo, FonteVideo, PedidoIdr, Quadro};

pub const MAGIC: u64 = 0xCAFE_BABE_CAFE_BABE;
pub const VERSAO: u32 = 8;
/// `"H264"` como fourcc.
pub const FORMATO_H264: u32 = 0x3436_3248;
/// `"HEVC"` como fourcc.
pub const FORMATO_HEVC: u32 = 0x4356_4548;
/// Tamanho do cabeçalho; os dados começam logo depois.
pub const CABECALHO: usize = 0x60;

const OFF_MAGIC: usize = 0x00; // u64
const OFF_VERSAO: usize = 0x08; // u32
const OFF_ID: usize = 0x10; // u64
const OFF_USADOS: usize = 0x18; // u64
const OFF_ULTIMO_CLIENTE: usize = 0x20; // f64, escrito pelo leitor
const OFF_PEDIR_CHAVE: usize = 0x28; // u8, o leitor só escreve 1
const OFF_LARGURA: usize = 0x2C; // u32
const OFF_ALTURA: usize = 0x30; // u32
const OFF_FORMATO: usize = 0x34; // u32
const OFF_CHAVE: usize = 0x3D; // u8
const OFF_GOP: usize = 0x40; // u32
const OFF_CAPTURA: usize = 0x48; // f64

/// Intervalo entre consultas com o sink ativo.
const INTERVALO: Duration = Duration::from_millis(1);
/// Intervalo quando não há o que ler (sem arquivo, formato errado, parado).
const INTERVALO_OCIOSO: Duration = Duration::from_millis(10);
/// De quanto em quanto tempo conferir se o arquivo foi removido ou recriado.
const CONFERIR_ARQUIVO: Duration = Duration::from_millis(100);
/// Sem quadro novo por este tempo, passa ao intervalo ocioso.
const PARADO: Duration = Duration::from_secs(1);

pub struct Memsink {
    caminho: PathBuf,
    /// SPS e PPS vistos por último; sobrevivem a uma nova sessão.
    parametros: Arc<Mutex<Option<Parametros>>>,
    /// Arquivo que pede ao kvmd para manter o `ustreamer` rodando.
    sinal: Option<PathBuf>,
}

impl Memsink {
    pub fn novo(caminho: &Path) -> Self {
        Self {
            caminho: caminho.to_owned(),
            parametros: Arc::default(),
            sinal: None,
        }
    }

    /// Enquanto houver sessão, grava `1` neste arquivo (`/tmp/need_ustreamer`).
    pub fn ligando_streamer(mut self, sinal: Option<PathBuf>) -> Self {
        self.sinal = sinal;
        self
    }
}

impl FonteVideo for Memsink {
    /// O arquivo pode ainda não existir (o `ustreamer` sobe sob demanda): o
    /// produtor espera por ele. Outros erros de abertura são devolvidos.
    fn abrir(&self) -> anyhow::Result<FluxoVideo> {
        let sink = match Sink::abrir(&self.caminho) {
            Ok(sink) => Some(sink),
            Err(erro) if erro.kind() == io::ErrorKind::NotFound => {
                warn!(caminho = %self.caminho.display(), "o sink de vídeo ainda não existe; aguardando");
                None
            }
            Err(erro) => {
                return Err(erro).with_context(|| format!("abrindo {}", self.caminho.display()));
            }
        };

        let (envio, recepcao) = mpsc::channel(FILA);
        let idr = PedidoIdr::default();
        let envio_vigia = envio.downgrade();
        let leitor = Leitor {
            caminho: self.caminho.clone(),
            sink,
            envio,
            idr: idr.clone(),
            filtro: Filtro::novo(Arc::clone(&self.parametros)),
        };
        if let Some(sinal) = self.sinal.clone() {
            manter_streamer(sinal, envio_vigia);
        }
        std::thread::Builder::new()
            .name("memsink".into())
            .spawn(move || leitor.executar())
            .context("criando a thread do memsink")?;
        Ok(FluxoVideo {
            quadros: recepcao,
            idr,
        })
    }
}

/// Outros componentes podem apagar o sinal, por isso ele é reescrito. No fim
/// da sessão é removido, se não existia antes.
fn manter_streamer(sinal: PathBuf, envio: mpsc::WeakSender<Quadro>) {
    let existia = sinal.exists();
    std::thread::spawn(move || {
        let mut falhando = false;
        while envio.upgrade().is_some_and(|e| !e.is_closed()) {
            match std::fs::write(&sinal, "1\n") {
                Ok(()) => {
                    if std::mem::take(&mut falhando) {
                        info!(caminho = %sinal.display(), "sinal do streamer gravado de novo");
                    }
                }
                // Avisa uma vez e continua tentando: o erro pode passar.
                Err(erro) => {
                    if !std::mem::replace(&mut falhando, true) {
                        warn!(%erro, caminho = %sinal.display(), "não foi possível ligar o streamer");
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        if !existia {
            let _ = std::fs::remove_file(&sinal);
        }
    });
}

/// Segundos em `CLOCK_MONOTONIC`, o relógio do `ustreamer`.
pub fn agora_monotonico() -> f64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` é válido para escrita; o relógio existe em Linux e macOS.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as f64 + ts.tv_nsec as f64 / 1e9
}

/// Metadados copiados junto com os dados de um quadro.
#[derive(Debug, Clone, Copy, Default)]
pub struct Meta {
    pub largura: u32,
    pub altura: u32,
    pub formato: u32,
    pub gop: u32,
    /// Instante da captura, em segundos.
    pub captura: f64,
}

enum Leitura {
    /// O produtor segura a trava.
    Ocupado,
    /// Nada novo.
    Nada,
    /// Cabeçalho que não sabemos ler.
    Invalido(Invalido),
    /// O arquivo mudou de tamanho: mapear de novo.
    Remapear,
    Quadro(Meta),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Invalido {
    Magic,
    Versao(u32),
    Tamanho(u64),
}

/// O arquivo do sink, mapeado.
struct Sink {
    arquivo: File,
    mapa: *mut u8,
    tamanho: usize,
    identidade: (u64, u64),
    ultimo_id: Option<u64>,
}

// SAFETY: o ponteiro é de um mapeamento exclusivo deste valor; o acesso é
// sempre por `&mut self`.
unsafe impl Send for Sink {}

impl Sink {
    fn abrir(caminho: &Path) -> io::Result<Self> {
        let arquivo = OpenOptions::new().read(true).write(true).open(caminho)?;
        let dados = arquivo.metadata()?;
        let tamanho = usize::try_from(dados.len()).unwrap_or(0);
        if !dados.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "o sink não é um arquivo",
            ));
        }
        if tamanho <= CABECALHO {
            // O produtor criou o arquivo mas ainda não o dimensionou.
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "sink ainda sem tamanho",
            ));
        }
        // SAFETY: descritor válido e `tamanho` igual ao do arquivo.
        let mapa = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                tamanho,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                arquivo.as_raw_fd(),
                0,
            )
        };
        if mapa == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            arquivo,
            mapa: mapa.cast(),
            tamanho,
            identidade: (dados.dev(), dados.ino()),
            ultimo_id: None,
        })
    }

    /// O caminho ainda leva ao arquivo mapeado?
    fn atual(&self, caminho: &Path) -> bool {
        std::fs::metadata(caminho).is_ok_and(|m| (m.dev(), m.ino()) == self.identidade)
    }

    /// Uma passada do protocolo, inteira sob a trava. Marca o cliente como vivo
    /// e, se `pedir_chave`, pede um IDR (a menos que o quadro lido já o seja).
    fn ler(&mut self, pedir_chave: bool, dados: &mut Vec<u8>) -> io::Result<Leitura> {
        let fd = self.arquivo.as_raw_fd();
        // SAFETY: descritor válido.
        if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let erro = io::Error::last_os_error();
            return match erro.kind() {
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => Ok(Leitura::Ocupado),
                _ => Err(erro),
            };
        }
        let leitura = self.ler_travado(pedir_chave, dados);
        // SAFETY: idem.
        unsafe { libc::flock(fd, libc::LOCK_UN) };
        leitura
    }

    fn ler_travado(&mut self, pedir_chave: bool, dados: &mut Vec<u8>) -> io::Result<Leitura> {
        // Tocar além do fim de um arquivo encolhido daria SIGBUS.
        if self.arquivo.metadata()?.len() != self.tamanho as u64 {
            return Ok(Leitura::Remapear);
        }
        if self.campo::<u64>(OFF_MAGIC) != MAGIC {
            return Ok(Leitura::Invalido(Invalido::Magic));
        }
        let versao = self.campo::<u32>(OFF_VERSAO);
        if versao != VERSAO {
            return Ok(Leitura::Invalido(Invalido::Versao(versao)));
        }
        self.gravar(OFF_ULTIMO_CLIENTE, agora_monotonico());

        let id = self.campo::<u64>(OFF_ID);
        let usados = self.campo::<u64>(OFF_USADOS);
        let novo = usados > 0 && self.ultimo_id != Some(id);
        if pedir_chave && !(novo && self.campo::<u8>(OFF_CHAVE) != 0) {
            self.gravar(OFF_PEDIR_CHAVE, 1u8);
        }
        if !novo {
            return Ok(Leitura::Nada);
        }
        self.ultimo_id = Some(id);
        if usados > (self.tamanho - CABECALHO) as u64 {
            return Ok(Leitura::Invalido(Invalido::Tamanho(usados)));
        }
        let usados = usados as usize;
        dados.clear();
        dados.reserve(usados);
        // SAFETY: `CABECALHO + usados <= tamanho` (conferido acima), o destino
        // tem capacidade e os dois não se sobrepõem. A trava impede o produtor
        // de escrever durante a cópia.
        unsafe {
            std::ptr::copy_nonoverlapping(self.mapa.add(CABECALHO), dados.as_mut_ptr(), usados);
            dados.set_len(usados);
        }
        Ok(Leitura::Quadro(Meta {
            largura: self.campo(OFF_LARGURA),
            altura: self.campo(OFF_ALTURA),
            formato: self.campo(OFF_FORMATO),
            gop: self.campo(OFF_GOP),
            captura: self.campo(OFF_CAPTURA),
        }))
    }

    fn campo<T: Copy>(&self, posicao: usize) -> T {
        debug_assert!(posicao + size_of::<T>() <= CABECALHO);
        // SAFETY: posição dentro do cabeçalho mapeado e alinhada para `T` (o
        // mapeamento começa em página e os offsets do protocolo são alinhados).
        unsafe { std::ptr::read_volatile(self.mapa.add(posicao).cast::<T>()) }
    }

    fn gravar<T: Copy>(&mut self, posicao: usize, valor: T) {
        debug_assert!(posicao + size_of::<T>() <= CABECALHO);
        // SAFETY: como em `campo`; o mapeamento é de escrita.
        unsafe { std::ptr::write_volatile(self.mapa.add(posicao).cast::<T>(), valor) }
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        // SAFETY: mapeamento criado em `abrir` com este tamanho.
        unsafe { libc::munmap(self.mapa.cast::<c_void>(), self.tamanho) };
    }
}

/// Motivo de um estado em que não há vídeo, para avisar uma vez só.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Problema {
    Ausente,
    Cabecalho(Invalido),
}

struct Leitor {
    caminho: PathBuf,
    sink: Option<Sink>,
    envio: mpsc::Sender<Quadro>,
    idr: PedidoIdr,
    filtro: Filtro,
}

impl Leitor {
    fn executar(mut self) {
        let mut dados = Vec::new();
        let mut pedido_da_sessao = false;
        let mut problema = None;
        let mut conferido = Instant::now();
        let mut ultimo_quadro = Instant::now();

        while !self.envio.is_closed() {
            pedido_da_sessao |= self.idr.tomar();

            if conferido.elapsed() >= CONFERIR_ARQUIVO {
                conferido = Instant::now();
                if self.sink.as_ref().is_some_and(|s| !s.atual(&self.caminho)) {
                    info!("o sink foi removido ou recriado; reabrindo");
                    self.sink = None;
                    self.filtro.buraco();
                }
            }

            let Some(sink) = self.sink.as_mut() else {
                match Sink::abrir(&self.caminho) {
                    Ok(sink) => {
                        info!("sink de vídeo aberto");
                        self.sink = Some(sink);
                        problema = None;
                    }
                    Err(erro) => {
                        if problema != Some(Problema::Ausente) {
                            warn!(%erro, caminho = %self.caminho.display(), "sink de vídeo indisponível");
                            problema = Some(Problema::Ausente);
                        }
                        std::thread::sleep(INTERVALO_OCIOSO);
                    }
                }
                continue;
            };

            let pedir = pedido_da_sessao || self.filtro.esperando_idr();
            match sink.ler(pedir, &mut dados) {
                Ok(Leitura::Quadro(meta)) => {
                    problema = None;
                    ultimo_quadro = Instant::now();
                    if let Some(quadro) = self.filtro.aceitar(&meta, &dados) {
                        let idr = quadro.idr;
                        match self.envio.try_send(quadro) {
                            Ok(()) => pedido_da_sessao &= !idr,
                            Err(mpsc::error::TrySendError::Full(_)) => {
                                debug!("a sessão não acompanha; descartando até o próximo IDR");
                                self.filtro.buraco();
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => return,
                        }
                    }
                }
                Ok(Leitura::Invalido(motivo)) => {
                    if problema != Some(Problema::Cabecalho(motivo)) {
                        match motivo {
                            // Normal logo depois de o arquivo ser criado.
                            Invalido::Magic => debug!("sink ainda não inicializado"),
                            Invalido::Versao(versao) => {
                                warn!(versao, esperada = VERSAO, "versão do memsink não suportada")
                            }
                            Invalido::Tamanho(usados) => warn!(usados, "quadro maior que o sink"),
                        }
                        problema = Some(Problema::Cabecalho(motivo));
                    }
                    self.filtro.buraco();
                }
                Ok(Leitura::Remapear) => {
                    self.sink = None;
                    self.filtro.buraco();
                    std::thread::sleep(INTERVALO_OCIOSO);
                    continue;
                }
                Ok(Leitura::Ocupado | Leitura::Nada) => {}
                Err(erro) => {
                    warn!(%erro, "falha ao ler o sink");
                    self.sink = None;
                    self.filtro.buraco();
                    std::thread::sleep(INTERVALO_OCIOSO);
                    continue;
                }
            }

            let ocioso = problema.is_some() || ultimo_quadro.elapsed() >= PARADO;
            std::thread::sleep(if ocioso { INTERVALO_OCIOSO } else { INTERVALO });
        }
    }
}

#[derive(Debug, Clone)]
struct Parametros {
    sps: Vec<u8>,
    pps: Vec<u8>,
    /// Resolução anunciada quando foram vistos.
    dimensoes: (u16, u16),
}

/// O que o decodificador da sessão já recebeu.
#[derive(Debug, Clone, Copy)]
struct Referencia {
    frame_num: u32,
    bits: u32,
    captura: f64,
    dimensoes: (u16, u16),
}

/// Aplica o contrato de [`FluxoVideo`]: nenhum quadro P depois de um buraco.
///
/// Cada quadro P precisa ter `frame_num` igual ao da última referência mais um.
/// Como o `frame_num` volta a zero a cada IDR (e dá a volta em
/// `2^log2_max_frame_num`), uma parada longa o bastante para um ciclo inteiro
/// também conta como buraco, medida pelo instante de captura.
struct Filtro {
    parametros: Arc<Mutex<Option<Parametros>>>,
    /// `None`: esperando um IDR.
    referencia: Option<Referencia>,
    formato_recusado: Option<u32>,
    sem_parametros_avisado: bool,
}

impl Filtro {
    fn novo(parametros: Arc<Mutex<Option<Parametros>>>) -> Self {
        Self {
            parametros,
            referencia: None,
            formato_recusado: None,
            sem_parametros_avisado: false,
        }
    }

    fn esperando_idr(&self) -> bool {
        self.referencia.is_none()
    }

    fn buraco(&mut self) {
        self.referencia = None;
    }

    fn aceitar(&mut self, meta: &Meta, dados: &[u8]) -> Option<Quadro> {
        if meta.formato != FORMATO_H264 {
            if self.formato_recusado != Some(meta.formato) {
                if meta.formato == FORMATO_HEVC {
                    warn!(
                        "o ustreamer está em H.265 (a interface Web pode ter trocado); o RDP precisa de H.264"
                    );
                } else {
                    warn!(
                        formato = format!("{:#010x}", meta.formato),
                        "formato de vídeo desconhecido"
                    );
                }
                self.formato_recusado = Some(meta.formato);
            }
            self.buraco();
            return None;
        }
        self.formato_recusado = None;

        let (Ok(largura @ 1..), Ok(altura @ 1..)) =
            (u16::try_from(meta.largura), u16::try_from(meta.altura))
        else {
            self.buraco();
            return None;
        };
        let dimensoes = (largura, altura);

        let unidade = Unidade::analisar(dados);
        let mut parametros = self.parametros.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(sps), Some(pps)) = (unidade.sps, unidade.pps) {
            *parametros = Some(Parametros {
                sps: sps.to_vec(),
                pps: pps.to_vec(),
                dimensoes,
            });
        }
        // Pacote sem imagem (só cabeçalhos): nada muda no decodificador.
        let fatia = unidade.fatia?;

        let conhecidos = parametros.as_ref().filter(|p| p.dimensoes == dimensoes);
        let bits = conhecidos.and_then(|p| bits_de_frame_num(&p.sps));
        let frame_num = bits.and_then(|b| frame_num(fatia.nal, b));

        let mut saida = None;
        if fatia.idr {
            match (conhecidos, bits, frame_num) {
                (Some(p), Some(_), Some(_)) => {
                    if unidade.sps.is_none() || unidade.pps.is_none() {
                        saida = Some(inserir_parametros(dados, &p.sps, &p.pps));
                    }
                }
                _ => {
                    if !self.sem_parametros_avisado {
                        warn!(
                            "IDR sem SPS/PPS conhecidos; aguardando um que os traga (ou reiniciar o ustreamer)"
                        );
                        self.sem_parametros_avisado = true;
                    }
                    self.referencia = None;
                    return None;
                }
            }
        } else {
            let anterior = self.referencia?;
            let maximo = 1u32 << anterior.bits;
            let esperado = (anterior.frame_num + 1) % maximo;
            let ciclo = if meta.gop > 0 {
                maximo.min(meta.gop)
            } else {
                maximo
            };
            // Metade do tempo de um ciclo a 60 qps, nunca menos de 100 ms.
            let limite = (f64::from(ciclo) / 120.0).max(0.1);
            if anterior.dimensoes != dimensoes
                || frame_num != Some(esperado)
                || meta.captura - anterior.captura > limite
            {
                debug!(?frame_num, esperado, "quadro perdido; pedindo IDR");
                self.referencia = None;
                return None;
            }
        }

        let (bits, frame_num) = (bits?, frame_num?);
        // Quadro que não é referência não avança a contagem.
        let frame_num = match self.referencia {
            Some(anterior) if !fatia.referencia => anterior.frame_num,
            _ => frame_num,
        };
        self.referencia = Some(Referencia {
            frame_num,
            bits,
            captura: meta.captura,
            dimensoes,
        });
        Some(Quadro {
            dados: saida.unwrap_or_else(|| dados.to_vec()),
            idr: fatia.idr,
            largura,
            altura,
        })
    }
}

struct Fatia<'a> {
    /// NAL inteiro, a começar pelo byte de cabeçalho.
    nal: &'a [u8],
    idr: bool,
    referencia: bool,
}

/// As partes de um quadro Annex B que interessam ao filtro.
struct Unidade<'a> {
    sps: Option<&'a [u8]>,
    pps: Option<&'a [u8]>,
    /// Primeira fatia de imagem.
    fatia: Option<Fatia<'a>>,
}

impl<'a> Unidade<'a> {
    fn analisar(dados: &'a [u8]) -> Self {
        let mut unidade = Unidade {
            sps: None,
            pps: None,
            fatia: None,
        };
        for nal in Nals::novo(dados) {
            let Some(&cabecalho) = nal.first() else {
                continue;
            };
            match cabecalho & 0x1f {
                7 => unidade.sps = Some(nal),
                8 => unidade.pps = Some(nal),
                tipo @ (1 | 5) => {
                    let referencia = cabecalho & 0x60 != 0;
                    unidade.fatia = Some(Fatia {
                        nal,
                        idr: tipo == 5,
                        referencia,
                    });
                    // SPS e PPS vêm antes; não é preciso percorrer o resto.
                    break;
                }
                _ => {}
            }
        }
        unidade
    }
}

/// NALs de um fluxo Annex B, sem os códigos de início.
struct Nals<'a> {
    resto: &'a [u8],
}

impl<'a> Nals<'a> {
    fn novo(dados: &'a [u8]) -> Self {
        Self {
            resto: inicio_de_nal(dados).map_or(&[], |i| &dados[i + 3..]),
        }
    }
}

fn inicio_de_nal(dados: &[u8]) -> Option<usize> {
    dados.windows(3).position(|j| j == [0, 0, 1])
}

impl<'a> Iterator for Nals<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        if self.resto.is_empty() {
            return None;
        }
        let dados = self.resto;
        let (mut nal, resto) = match inicio_de_nal(dados) {
            Some(i) => (&dados[..i], &dados[i + 3..]),
            None => (dados, &dados[dados.len()..]),
        };
        self.resto = resto;
        // Zeros finais pertencem ao código de início seguinte.
        while let [antes @ .., 0] = nal {
            nal = antes;
        }
        Some(nal)
    }
}

/// Acrescenta SPS e PPS a um IDR, depois do delimitador de acesso se houver.
fn inserir_parametros(dados: &[u8], sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let tem_aud =
        inicio_de_nal(dados).is_some_and(|i| dados.get(i + 3).is_some_and(|b| b & 0x1f == 9));
    // AUD: código de início, cabeçalho e um byte de conteúdo.
    let corte = if tem_aud {
        let apos = inicio_de_nal(dados).unwrap_or(0) + 3;
        inicio_de_nal(&dados[apos..]).map_or(0, |i| apos + i)
    } else {
        0
    };
    let mut saida = Vec::with_capacity(dados.len() + sps.len() + pps.len() + 8);
    saida.extend_from_slice(&dados[..corte]);
    for nal in [sps, pps] {
        saida.extend_from_slice(&[0, 0, 0, 1]);
        saida.extend_from_slice(nal);
    }
    saida.extend_from_slice(&dados[corte..]);
    saida
}

/// Leitor de bits de um NAL, já sem os bytes de prevenção de emulação.
struct Bits<'a> {
    bytes: std::slice::Iter<'a, u8>,
    zeros: u32,
    atual: u8,
    restam: u32,
}

impl<'a> Bits<'a> {
    fn novo(carga: &'a [u8]) -> Self {
        Self {
            bytes: carga.iter(),
            zeros: 0,
            atual: 0,
            restam: 0,
        }
    }

    fn bit(&mut self) -> Option<u32> {
        if self.restam == 0 {
            let mut byte = *self.bytes.next()?;
            if self.zeros >= 2 && byte == 3 {
                self.zeros = 0;
                byte = *self.bytes.next()?;
            }
            self.zeros = if byte == 0 { self.zeros + 1 } else { 0 };
            self.atual = byte;
            self.restam = 8;
        }
        self.restam -= 1;
        Some(u32::from(self.atual >> self.restam) & 1)
    }

    fn ler(&mut self, quantos: u32) -> Option<u32> {
        (0..quantos).try_fold(0, |v, _| Some((v << 1) | self.bit()?))
    }

    /// Exp-Golomb sem sinal (`ue(v)`).
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.ler(zeros)?)
    }

    /// Exp-Golomb com sinal (`se(v)`).
    fn se(&mut self) -> Option<i64> {
        let v = i64::from(self.ue()?);
        Some(if v % 2 == 1 { (v + 1) / 2 } else { -(v / 2) })
    }
}

/// `log2_max_frame_num` de um SPS (NAL inteiro). `None` se não der para ler ou
/// se os planos de cor forem separados, caso que o codificador não usa.
fn bits_de_frame_num(sps: &[u8]) -> Option<u32> {
    let mut bits = Bits::novo(sps.get(1..)?);
    let perfil = bits.ler(8)?;
    bits.ler(16)?; // restrições e nível
    bits.ue()?; // seq_parameter_set_id
    if matches!(
        perfil,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        let croma = bits.ue()?;
        if croma == 3 && bits.bit()? == 1 {
            return None;
        }
        bits.ue()?; // bit_depth_luma_minus8
        bits.ue()?; // bit_depth_chroma_minus8
        bits.bit()?; // qpprime_y_zero_transform_bypass_flag
        if bits.bit()? == 1 {
            for i in 0..if croma == 3 { 12 } else { 8 } {
                if bits.bit()? == 0 {
                    continue;
                }
                let (mut ultima, mut proxima) = (8i64, 8i64);
                for _ in 0..if i < 6 { 16 } else { 64 } {
                    if proxima != 0 {
                        proxima = (ultima + bits.se()?).rem_euclid(256);
                    }
                    if proxima != 0 {
                        ultima = proxima;
                    }
                }
            }
        }
    }
    let total = bits.ue()?.checked_add(4)?;
    (total <= 16).then_some(total)
}

/// `frame_num` de uma fatia (NAL inteiro).
fn frame_num(fatia: &[u8], total: u32) -> Option<u32> {
    let mut bits = Bits::novo(fatia.get(1..)?);
    bits.ue()?; // first_mb_in_slice
    bits.ue()?; // slice_type
    bits.ue()?; // pic_parameter_set_id
    bits.ler(total)
}

#[cfg(test)]
mod testes {
    use super::*;

    // SPS High com log2_max_frame_num = 4: perfil 100, nível 42, sps_id 0,
    // croma 1, profundidades 8, sem matrizes.
    const SPS: &[u8] = &[0x67, 100, 0, 42, 0b1010_1100, 0b1000_0000];
    const PPS: &[u8] = &[0x68, 0xee];

    /// Fatia com first_mb 0, slice_type 0, pps_id 0 e `frame_num` de 4 bits.
    fn fatia(cabecalho: u8, num: u8) -> Vec<u8> {
        vec![0, 0, 0, 1, cabecalho, 0b1110_0000 | (num << 1) | 1]
    }

    fn idr() -> Vec<u8> {
        inserir_parametros(&fatia(0x65, 0), SPS, PPS)
    }

    fn p(num: u8) -> Vec<u8> {
        fatia(0x41, num)
    }

    fn meta(captura: f64) -> Meta {
        Meta {
            largura: 1920,
            altura: 1080,
            formato: FORMATO_H264,
            gop: 30,
            captura,
        }
    }

    fn filtro() -> Filtro {
        Filtro::novo(Arc::default())
    }

    #[test]
    fn sinal_do_streamer_insiste_depois_de_falhar() {
        let pasta = std::env::temp_dir().join(format!("sinal-{}", std::process::id()));
        let sinal = pasta.join("need");
        let _ = std::fs::remove_dir_all(&pasta);
        let (envio, _recepcao) = mpsc::channel(1);
        // A pasta não existe: as primeiras gravações falham.
        manter_streamer(sinal.clone(), envio.downgrade());
        std::thread::sleep(Duration::from_millis(200));
        std::fs::create_dir(&pasta).unwrap();
        let inicio = Instant::now();
        while !sinal.exists() && inicio.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(sinal.exists());
        drop(envio);
        while sinal.exists() && inicio.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!sinal.exists(), "o sinal que não existia é removido no fim");
        std::fs::remove_dir_all(pasta).unwrap();
    }

    #[test]
    fn le_frame_num() {
        assert_eq!(bits_de_frame_num(SPS), Some(4));
        assert_eq!(frame_num(&p(11)[4..], 4), Some(11));
    }

    #[test]
    fn remove_prevencao_de_emulacao() {
        let mut bits = Bits::novo(&[0, 0, 3, 1]);
        assert_eq!(bits.ler(24), Some(1));
    }

    #[test]
    fn exige_idr_e_sequencia() {
        let mut f = filtro();
        assert!(f.aceitar(&meta(0.0), &p(1)).is_none());
        assert!(f.aceitar(&meta(0.0), &idr()).is_some_and(|q| q.idr));
        assert!(f.aceitar(&meta(0.01), &p(1)).is_some());
        assert!(f.aceitar(&meta(0.02), &p(3)).is_none(), "salto");
        assert!(f.esperando_idr());
        assert!(
            f.aceitar(&meta(0.03), &p(4)).is_none(),
            "P depois do buraco"
        );
        assert!(f.aceitar(&meta(0.04), &idr()).is_some());
    }

    #[test]
    fn frame_num_da_a_volta() {
        let mut f = filtro();
        f.aceitar(&meta(0.0), &idr()).unwrap();
        for i in 1..40u8 {
            assert!(
                f.aceitar(&meta(f64::from(i) / 60.0), &p(i % 16)).is_some(),
                "quadro {i}"
            );
        }
    }

    #[test]
    fn parada_longa_conta_como_buraco() {
        let mut f = filtro();
        f.aceitar(&meta(0.0), &idr()).unwrap();
        // Um ciclo inteiro perdido: o frame_num bate, o tempo não.
        assert!(f.aceitar(&meta(17.0 / 60.0), &p(1)).is_none());
    }

    #[test]
    fn quadro_sem_referencia_nao_avanca() {
        let mut f = filtro();
        f.aceitar(&meta(0.0), &idr()).unwrap();
        assert!(f.aceitar(&meta(0.01), &fatia(0x01, 1)).is_some());
        assert!(f.aceitar(&meta(0.02), &p(1)).is_some());
    }

    #[test]
    fn mudanca_de_resolucao_exige_idr_com_parametros() {
        let mut f = filtro();
        f.aceitar(&meta(0.0), &idr()).unwrap();
        let menor = Meta {
            largura: 1280,
            altura: 720,
            ..meta(0.01)
        };
        assert!(f.aceitar(&menor, &p(1)).is_none());
        // Os parâmetros guardados são de outra resolução: não servem.
        assert!(f.aceitar(&menor, &fatia(0x65, 0)).is_none());
        let quadro = f.aceitar(&menor, &idr()).unwrap();
        assert_eq!((quadro.largura, quadro.altura), (1280, 720));
    }

    #[test]
    fn repoe_parametros_no_idr() {
        let cache = Arc::default();
        Filtro::novo(Arc::clone(&cache))
            .aceitar(&meta(0.0), &idr())
            .unwrap();
        // Outra sessão: o IDR chega sem SPS/PPS.
        let mut com_aud = vec![0, 0, 0, 1, 9, 0xf0];
        com_aud.extend(fatia(0x65, 0));
        let quadro = Filtro::novo(cache).aceitar(&meta(1.0), &com_aud).unwrap();
        let tipos: Vec<u8> = Nals::novo(&quadro.dados).map(|n| n[0] & 0x1f).collect();
        assert_eq!(tipos, [9, 7, 8, 5]);
    }

    #[test]
    fn nao_entrega_hevc() {
        let mut f = filtro();
        f.aceitar(&meta(0.0), &idr()).unwrap();
        let hevc = Meta {
            formato: FORMATO_HEVC,
            ..meta(0.01)
        };
        assert!(f.aceitar(&hevc, &idr()).is_none());
        assert!(f.aceitar(&meta(0.02), &p(1)).is_none());
    }

    #[test]
    fn dados_truncados_nao_quebram() {
        let mut f = filtro();
        let completo = idr();
        for n in 0..completo.len() {
            f.aceitar(&meta(0.0), &completo[..n]);
        }
        assert_eq!(bits_de_frame_num(&[0x67]), None);
        assert_eq!(bits_de_frame_num(&[0x67, 100, 0, 0, 0, 0, 0]), None);
    }
}
