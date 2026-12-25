//! Produtor falso do memsink: grava num arquivo comum, no protocolo do
//! `ustreamer` (versão 8 da GL), os quadros de um H.264 com delimitadores (AUD).
//!
//! ```sh
//! cargo run --example memsink_falso -- --saida /tmp/sink.h264
//! cargo run -- --memsink /tmp/sink.h264 ...
//! ```
//!
//! Os offsets estão repetidos aqui de propósito, sem usar os do leitor, para que
//! um erro num dos lados apareça nos testes (`tests/memsink.rs`, que inclui este
//! arquivo como módulo).

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail, ensure};

const MAGIC: u64 = 0xCAFE_BABE_CAFE_BABE;
pub const VERSAO: u32 = 8;
pub const H264: u32 = 0x3436_3248;
pub const HEVC: u32 = 0x4356_4548;
const CABECALHO: usize = 96;
/// Área de dados do sink H.264 no firmware da GL.
pub const DADOS: usize = 3 * 1024 * 1024;
/// Sem cliente por este tempo, o `ustreamer` para de codificar.
const TTL_CLIENTE: f64 = 10.0;

pub fn agora() -> f64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` é válido para escrita.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as f64 + ts.tv_nsec as f64 / 1e9
}

/// Metadados de um quadro publicado.
#[derive(Debug, Clone, Copy)]
pub struct Publicacao {
    pub largura: u32,
    pub altura: u32,
    pub formato: u32,
    pub gop: u32,
    pub chave: bool,
    pub captura: f64,
}

/// O lado do `ustreamer`.
pub struct Produtor {
    arquivo: File,
    mapa: *mut u8,
    versao: u32,
}

// SAFETY: mapeamento exclusivo deste valor.
unsafe impl Send for Produtor {}

impl Produtor {
    /// Como o `ustreamer`: cria sem truncar, dimensiona e inicializa vazio.
    pub fn criar(caminho: &Path) -> io::Result<Self> {
        Self::criar_com_versao(caminho, VERSAO)
    }

    pub fn criar_com_versao(caminho: &Path, versao: u32) -> io::Result<Self> {
        let arquivo = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(caminho)?;
        arquivo.set_len((CABECALHO + DADOS) as u64)?;
        // SAFETY: descritor válido e arquivo com o tamanho pedido.
        let mapa = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                CABECALHO + DADOS,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                arquivo.as_raw_fd(),
                0,
            )
        };
        if mapa == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let mut produtor = Self {
            arquivo,
            mapa: mapa.cast(),
            versao,
        };
        let vazio = Publicacao {
            largura: 0,
            altura: 0,
            formato: 0,
            gop: 0,
            chave: false,
            captura: 0.0,
        };
        produtor.publicar(&[], &vazio)?;
        Ok(produtor)
    }

    fn ler<T: Copy>(&self, posicao: usize) -> T {
        // SAFETY: posição alinhada, dentro do cabeçalho.
        unsafe { std::ptr::read_volatile(self.mapa.add(posicao).cast()) }
    }

    fn gravar<T: Copy>(&mut self, posicao: usize, valor: T) {
        // SAFETY: idem.
        unsafe { std::ptr::write_volatile(self.mapa.add(posicao).cast(), valor) }
    }

    /// Espera a trava por até 1 s, como o `ustreamer`.
    fn travar(&self) -> io::Result<bool> {
        let prazo = Instant::now() + Duration::from_secs(1);
        loop {
            // SAFETY: descritor válido.
            if unsafe { libc::flock(self.arquivo.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0
            {
                return Ok(true);
            }
            let erro = io::Error::last_os_error();
            if erro.kind() != io::ErrorKind::WouldBlock {
                return Err(erro);
            }
            if Instant::now() > prazo {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Publica um quadro. `false` se foi pulado (trava ocupada ou grande demais).
    pub fn publicar(&mut self, dados: &[u8], quadro: &Publicacao) -> io::Result<bool> {
        if dados.len() > DADOS || !self.travar()? {
            return Ok(false);
        }
        // SAFETY: `dados` cabe na área mapeada depois do cabeçalho.
        unsafe {
            std::ptr::copy_nonoverlapping(dados.as_ptr(), self.mapa.add(CABECALHO), dados.len())
        };
        self.gravar(0x18, dados.len() as u64);
        self.gravar(0x2C, quadro.largura);
        self.gravar(0x30, quadro.altura);
        self.gravar(0x34, quadro.formato);
        self.gravar(0x38, quadro.largura);
        self.gravar(0x3C, 1u8); // online
        self.gravar(0x3D, u8::from(quadro.chave));
        self.gravar(0x40, quadro.gop);
        self.gravar(0x48, quadro.captura);
        self.gravar(0x50, quadro.captura);
        self.gravar(0x58, quadro.captura);
        if quadro.chave && self.ler::<u8>(0x28) != 0 {
            self.gravar(0x28, 0u8);
        }
        // Como o `ustreamer`, o `id` vem do relógio: muda, mas não conta.
        let micros = (agora() * 1e6) as u64;
        let anterior: u64 = self.ler(0x10);
        let mut id = micros.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        if id == anterior {
            id = id.wrapping_add(1);
        }
        self.gravar(0x10, id);
        self.gravar(0x08, self.versao);
        self.gravar(0x00, MAGIC);
        // SAFETY: descritor válido.
        unsafe { libc::flock(self.arquivo.as_raw_fd(), libc::LOCK_UN) };
        Ok(true)
    }

    /// O leitor pediu um IDR e ele ainda não saiu.
    pub fn idr_pedido(&self) -> bool {
        self.ler::<u8>(0x28) != 0
    }

    /// Último sinal de vida do leitor, em `CLOCK_MONOTONIC`.
    pub fn ultimo_cliente(&self) -> f64 {
        self.ler(0x20)
    }

    pub fn tem_cliente(&self) -> bool {
        self.ultimo_cliente() + TTL_CLIENTE > agora()
    }
}

impl Drop for Produtor {
    fn drop(&mut self) {
        // SAFETY: mapeamento criado em `criar_com_versao`.
        unsafe { libc::munmap(self.mapa.cast(), CABECALHO + DADOS) };
    }
}

/// Quadros de um arquivo Annex B, sem os AUD (o codificador do Comet não os põe).
pub struct Fita {
    pub quadros: Vec<Vec<u8>>,
    pub chaves: Vec<bool>,
}

impl Fita {
    pub fn carregar(caminho: &Path) -> anyhow::Result<Self> {
        let dados =
            std::fs::read(caminho).with_context(|| format!("lendo {}", caminho.display()))?;
        let mut quadros: Vec<Vec<u8>> = Vec::new();
        for (inicio, fim) in nals(&dados) {
            match dados[inicio.1] & 0x1f {
                9 => quadros.push(Vec::new()),
                _ => {
                    if let Some(quadro) = quadros.last_mut() {
                        quadro.extend_from_slice(&dados[inicio.0..fim]);
                    }
                }
            }
        }
        quadros.retain(|q| !q.is_empty());
        let chaves: Vec<bool> = quadros.iter().map(|q| tipos(q).contains(&5)).collect();
        ensure!(
            chaves.first() == Some(&true),
            "o arquivo precisa ter AUD e começar por um IDR"
        );
        Ok(Self { quadros, chaves })
    }

    /// Distância entre os dois primeiros IDR.
    fn gop(&self) -> u32 {
        self.chaves
            .iter()
            .skip(1)
            .position(|&c| c)
            .map_or(self.quadros.len(), |p| p + 1) as u32
    }
}

/// Para cada NAL: (início do código de início, início do NAL) e fim.
fn nals(dados: &[u8]) -> Vec<((usize, usize), usize)> {
    let mut inicios = Vec::new();
    let mut i = 0;
    while i + 3 < dados.len() {
        if dados[i..i + 3] == [0, 0, 1] {
            inicios.push((if i > 0 && dados[i - 1] == 0 { i - 1 } else { i }, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let fins: Vec<usize> = inicios
        .iter()
        .skip(1)
        .map(|p| p.0)
        .chain([dados.len()])
        .collect();
    inicios.into_iter().zip(fins).collect()
}

/// Tipos dos NALs de um quadro.
pub fn tipos(quadro: &[u8]) -> Vec<u8> {
    nals(quadro)
        .iter()
        .map(|(inicio, _)| quadro[inicio.1] & 0x1f)
        .collect()
}

/// O mesmo quadro sem SPS e PPS.
pub fn sem_parametros(quadro: &[u8]) -> Vec<u8> {
    nals(quadro)
        .iter()
        .filter(|(inicio, _)| !matches!(quadro[inicio.1] & 0x1f, 7 | 8))
        .flat_map(|&(inicio, fim)| quadro[inicio.0..fim].iter().copied())
        .collect()
}

/// Toca uma [`Fita`] em laço num [`Produtor`].
pub struct Reprodutor {
    pub fita: Fita,
    pub largura: u32,
    pub altura: u32,
    pub formato: u32,
    /// Próximo quadro da fita.
    pub proximo: usize,
    /// Deixa de publicar um quadro a cada tantos.
    pub perder_a_cada: Option<u64>,
    /// Só o primeiro IDR leva SPS e PPS.
    pub so_um_sps: bool,
    passos: u64,
    ultimo_idr_forcado: Option<f64>,
}

impl Reprodutor {
    pub fn novo(fita: Fita, largura: u32, altura: u32) -> Self {
        Self {
            fita,
            largura,
            altura,
            formato: H264,
            proximo: 0,
            perder_a_cada: None,
            so_um_sps: false,
            passos: 0,
            ultimo_idr_forcado: None,
        }
    }

    /// Avança até o próximo IDR da fita.
    pub fn ir_para_idr(&mut self) {
        let total = self.fita.quadros.len();
        if let Some(i) = (0..total)
            .map(|d| (self.proximo + d) % total)
            .find(|&i| self.fita.chaves[i])
        {
            self.proximo = i;
        }
    }

    /// Publica (ou perde) o próximo quadro. Atende pedido de IDR, no máximo um
    /// por segundo, saltando para o próximo IDR da fita. Devolve o índice do
    /// quadro publicado.
    pub fn passo(&mut self, produtor: &mut Produtor, captura: f64) -> io::Result<Option<usize>> {
        if produtor.idr_pedido()
            && self
                .ultimo_idr_forcado
                .is_none_or(|antes| captura - antes >= 1.0)
        {
            self.ultimo_idr_forcado = Some(captura);
            self.ir_para_idr();
        }
        let indice = self.proximo;
        self.proximo = (indice + 1) % self.fita.quadros.len();
        self.passos += 1;
        if self
            .perder_a_cada
            .is_some_and(|n| n > 0 && self.passos.is_multiple_of(n))
        {
            return Ok(None);
        }
        let dados = &self.fita.quadros[indice];
        let quadro = Publicacao {
            largura: self.largura,
            altura: self.altura,
            formato: self.formato,
            gop: self.fita.gop(),
            chave: self.fita.chaves[indice],
            captura,
        };
        let publicado = if self.so_um_sps && quadro.chave && self.passos > 1 {
            produtor.publicar(&sem_parametros(dados), &quadro)?
        } else {
            produtor.publicar(dados, &quadro)?
        };
        Ok(publicado.then_some(indice))
    }
}

const AJUDA: &str = "uso: memsink_falso --saida ARQUIVO [opções]
  --entrada ARQ            H.264 com AUD (padrão amostras/teste.h264)
  --fps N                  quadros por segundo (padrão 60)
  --largura N --altura N   resolução anunciada (padrão 1920x1080)
  --quadros N              encerra depois de N quadros (padrão: não encerra)
  --perder-a-cada N        deixa de publicar um quadro a cada N
  --trocar-a-cada N        alterna a resolução a cada N quadros
  --alternativa LxA[,ARQ]  a outra resolução (padrão 1280x720). Sem ARQ, só o
                           cabeçalho muda; a imagem continua a mesma
  --so-um-sps              só o primeiro IDR leva SPS e PPS
  --sem-ttl                publica mesmo sem leitor";

#[allow(dead_code)] // nos testes este arquivo é um módulo
fn main() -> anyhow::Result<()> {
    let mut saida = None;
    let mut entrada = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/amostras/teste.h264"));
    let (mut fps, mut largura, mut altura) = (60u32, 1920u32, 1080u32);
    let (mut quadros, mut perder, mut trocar) = (None, None, None);
    let (mut alt_largura, mut alt_altura, mut alt_entrada) = (1280u32, 720u32, None);
    let (mut so_um_sps, mut sem_ttl) = (false, false);

    let mut args = std::env::args().skip(1);
    while let Some(chave) = args.next() {
        match chave.as_str() {
            "--so-um-sps" => so_um_sps = true,
            "--sem-ttl" => sem_ttl = true,
            "--ajuda" | "--help" | "-h" => {
                println!("{AJUDA}");
                return Ok(());
            }
            _ => {
                let valor = args
                    .next()
                    .with_context(|| format!("falta o valor de {chave}\n{AJUDA}"))?;
                match chave.as_str() {
                    "--saida" => saida = Some(PathBuf::from(valor)),
                    "--entrada" => entrada = valor.into(),
                    "--fps" => fps = valor.parse()?,
                    "--largura" => largura = valor.parse()?,
                    "--altura" => altura = valor.parse()?,
                    "--quadros" => quadros = Some(valor.parse::<u64>()?),
                    "--perder-a-cada" => perder = Some(valor.parse()?),
                    "--trocar-a-cada" => trocar = Some(valor.parse::<u64>()?),
                    "--alternativa" => {
                        let (resolucao, arquivo) = valor
                            .split_once(',')
                            .map_or((valor.as_str(), None), |(r, a)| (r, Some(a)));
                        let (l, a) = resolucao.split_once('x').context("use LxA")?;
                        (alt_largura, alt_altura) = (l.parse()?, a.parse()?);
                        alt_entrada = arquivo.map(PathBuf::from);
                    }
                    _ => bail!("opção desconhecida: {chave}\n{AJUDA}"),
                }
            }
        }
    }
    let saida = saida.with_context(|| format!("falta --saida\n{AJUDA}"))?;
    ensure!(fps > 0, "--fps deve ser maior que zero");
    ensure!(
        std::fs::canonicalize(&saida).ok() != std::fs::canonicalize(&entrada).ok()
            || !saida.exists(),
        "--saida não pode ser o arquivo de entrada"
    );

    let mut reprodutor = Reprodutor::novo(Fita::carregar(&entrada)?, largura, altura);
    reprodutor.perder_a_cada = perder;
    reprodutor.so_um_sps = so_um_sps;
    let mut outra_fita = alt_entrada.map(|a| Fita::carregar(&a)).transpose()?;
    let mut outra_resolucao = (alt_largura, alt_altura);

    let mut produtor = Produtor::criar(&saida)?;
    println!("publicando em {} a {fps} qps", saida.display());

    let intervalo = Duration::from_secs(1) / fps;
    let mut proximo = Instant::now();
    let mut contador = 0u64;
    while quadros.is_none_or(|n| contador < n) {
        proximo += intervalo;
        std::thread::sleep(proximo.saturating_duration_since(Instant::now()));
        if !sem_ttl && !produtor.tem_cliente() {
            continue;
        }
        if trocar.is_some_and(|n| n > 0 && contador > 0 && contador.is_multiple_of(n)) {
            let atual = (reprodutor.largura, reprodutor.altura);
            (reprodutor.largura, reprodutor.altura) = outra_resolucao;
            outra_resolucao = atual;
            if let Some(fita) = &mut outra_fita {
                std::mem::swap(&mut reprodutor.fita, fita);
                reprodutor.proximo = 0;
            }
            // O codificador reinicia: recomeça num IDR.
            reprodutor.ir_para_idr();
            println!("resolução {}x{}", reprodutor.largura, reprodutor.altura);
        }
        reprodutor.passo(&mut produtor, agora())?;
        contador += 1;
    }
    Ok(())
}
