//! O leitor do memsink contra o produtor falso de `examples/memsink_falso.rs`.
//! Precisa de `amostras/teste.h264` (`scripts/gerar-video.sh`).

#[allow(dead_code)]
#[path = "../examples/memsink_falso.rs"]
mod produtor;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use produtor::{Fita, HEVC, Produtor, Publicacao, Reprodutor, agora, tipos};
use servidor_rdp::video::memsink::{Memsink, agora_monotonico};
use servidor_rdp::video::{FluxoVideo, FonteVideo, Quadro};

const QPS: f64 = 60.0;

/// Caminho temporário, apagado ao sair.
struct Arquivo(PathBuf);

impl Arquivo {
    fn novo() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let caminho =
            std::env::temp_dir().join(format!("kvmd::teste-{}-{n}.h264", std::process::id()));
        let _ = std::fs::remove_file(&caminho);
        Self(caminho)
    }
}

impl Drop for Arquivo {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn fita() -> Fita {
    Fita::carregar(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/amostras/teste.h264"
    )))
    .unwrap()
}

fn abrir(caminho: &Path) -> FluxoVideo {
    Memsink::novo(caminho).abrir().unwrap()
}

fn esperar(o_que: &str, mut condicao: impl FnMut() -> bool) {
    let prazo = Instant::now() + Duration::from_secs(3);
    while !condicao() {
        assert!(Instant::now() < prazo, "tempo esgotado: {o_que}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Publicador passo a passo: cada quadro é lido antes do seguinte.
struct Bancada {
    produtor: Produtor,
    reprodutor: Reprodutor,
    captura: f64,
}

impl Bancada {
    fn nova(caminho: &Path) -> Self {
        Self {
            produtor: Produtor::criar(caminho).unwrap(),
            reprodutor: Reprodutor::novo(fita(), 1920, 1080),
            captura: agora(),
        }
    }

    /// Publica o próximo quadro e espera o leitor passar por ele.
    fn passo(&mut self) -> Option<usize> {
        self.captura += 1.0 / QPS;
        let indice = self
            .reprodutor
            .passo(&mut self.produtor, self.captura)
            .unwrap();
        self.esperar_leitor();
        indice
    }

    fn esperar_leitor(&self) {
        // Um sinal de vida posterior à publicação é de uma passada que a viu.
        let marca = agora();
        esperar("o leitor passar", || self.produtor.ultimo_cliente() > marca);
    }

    /// Espera o pedido de IDR e deixa passar o intervalo mínimo entre dois IDR
    /// sob demanda (1 s, no relógio da fita).
    fn liberar_idr(&mut self) {
        esperar("o pedido de IDR", || self.produtor.idr_pedido());
        self.captura += 1.0;
    }

    fn receber(&self, fluxo: &mut FluxoVideo) -> Quadro {
        let mut quadro = None;
        esperar("um quadro", || {
            quadro = fluxo.quadros.try_recv().ok();
            quadro.is_some()
        });
        quadro.unwrap()
    }

    /// Publica um quadro, que tem de ser entregue.
    fn entregue(&mut self, fluxo: &mut FluxoVideo) -> (usize, Quadro) {
        let indice = self.passo().expect("publicado");
        (indice, self.receber(fluxo))
    }

    /// Publica um quadro, que não pode ser entregue.
    fn retido(&mut self, fluxo: &mut FluxoVideo) -> usize {
        let indice = self.passo().expect("publicado");
        std::thread::sleep(Duration::from_millis(5));
        assert!(
            fluxo.quadros.try_recv().is_err(),
            "o quadro {indice} não podia sair"
        );
        indice
    }
}

#[test]
fn entrega_em_ordem_e_mantem_o_cliente_vivo() {
    let arquivo = Arquivo::novo();
    let mut b = Bancada::nova(&arquivo.0);
    assert_eq!(b.produtor.ultimo_cliente(), 0.0);
    let mut fluxo = abrir(&arquivo.0);
    b.esperar_leitor();

    // Mesmo relógio nos dois lados, e o pedido de IDR inicial.
    assert!((agora_monotonico() - b.produtor.ultimo_cliente()).abs() < 1.0);
    assert!(b.produtor.tem_cliente());
    assert!(b.produtor.idr_pedido());

    for esperado in 0..130 {
        let (indice, quadro) = b.entregue(&mut fluxo);
        assert_eq!(indice, esperado);
        assert_eq!(quadro.dados, b.reprodutor.fita.quadros[indice]);
        assert_eq!(quadro.idr, b.reprodutor.fita.chaves[indice]);
        assert_eq!((quadro.largura, quadro.altura), (1920, 1080));
    }
    assert!(!b.produtor.idr_pedido());
}

#[test]
fn comeco_no_meio_do_gop_pede_idr() {
    let arquivo = Arquivo::novo();
    let mut b = Bancada::nova(&arquivo.0);
    // O quadro que já está no sink é um P, e o primeiro pedido é ignorado.
    b.reprodutor.proximo = 5;
    let p = Publicacao {
        largura: 1920,
        altura: 1080,
        formato: produtor::H264,
        gop: 60,
        chave: false,
        captura: agora(),
    };
    b.produtor
        .publicar(&b.reprodutor.fita.quadros[5].clone(), &p)
        .unwrap();
    let mut fluxo = abrir(&arquivo.0);
    b.esperar_leitor();
    assert!(b.produtor.idr_pedido());
    assert!(fluxo.quadros.try_recv().is_err());

    let (indice, quadro) = b.entregue(&mut fluxo);
    assert!(
        quadro.idr,
        "o produtor atende o pedido saltando para um IDR"
    );
    assert_eq!(indice, 60);
}

#[test]
fn quadro_perdido_retem_ate_o_idr() {
    let arquivo = Arquivo::novo();
    let mut b = Bancada::nova(&arquivo.0);
    let mut fluxo = abrir(&arquivo.0);
    for _ in 0..10 {
        b.entregue(&mut fluxo);
    }
    b.reprodutor.proximo += 1; // some o quadro 10

    assert_eq!(b.retido(&mut fluxo), 11);
    b.liberar_idr();
    let (indice, quadro) = b.entregue(&mut fluxo);
    assert!(quadro.idr);
    assert_eq!(indice, 60);
    assert_eq!(b.entregue(&mut fluxo).0, 61);
}

#[test]
fn pedido_da_sessao_chega_ao_produtor() {
    let arquivo = Arquivo::novo();
    let mut b = Bancada::nova(&arquivo.0);
    let mut fluxo = abrir(&arquivo.0);
    for _ in 0..3 {
        b.entregue(&mut fluxo);
    }
    assert!(!b.produtor.idr_pedido());
    fluxo.idr.pedir();
    b.liberar_idr();
    let (indice, quadro) = b.entregue(&mut fluxo);
    assert!(quadro.idr);
    assert_eq!(indice, 60);
    b.esperar_leitor();
    assert!(!b.produtor.idr_pedido());
}

#[test]
fn troca_de_resolucao() {
    let arquivo = Arquivo::novo();
    let mut b = Bancada::nova(&arquivo.0);
    let mut fluxo = abrir(&arquivo.0);
    for _ in 0..3 {
        b.entregue(&mut fluxo);
    }
    // Um P com outra resolução: o IDR do novo codificador se perdeu.
    (b.reprodutor.largura, b.reprodutor.altura) = (1280, 720);
    b.retido(&mut fluxo);
    b.liberar_idr();
    let (_, quadro) = b.entregue(&mut fluxo);
    assert!(quadro.idr);
    assert_eq!((quadro.largura, quadro.altura), (1280, 720));
}

#[test]
fn repoe_sps_e_pps() {
    let arquivo = Arquivo::novo();
    let mut b = Bancada::nova(&arquivo.0);
    b.reprodutor.so_um_sps = true;
    let mut fluxo = abrir(&arquivo.0);
    for n in 0..62 {
        let (indice, quadro) = b.entregue(&mut fluxo);
        if n == 60 {
            assert!(quadro.idr);
            let t = tipos(&quadro.dados);
            assert_eq!(&t[..2], [7, 8]);
            assert_eq!(t.iter().filter(|&&x| x == 7).count(), 1);
            assert!(
                quadro.dados.len()
                    > produtor::sem_parametros(&b.reprodutor.fita.quadros[indice]).len()
            );
        }
    }
}

#[test]
fn hevc_nao_e_enviado() {
    let arquivo = Arquivo::novo();
    let mut b = Bancada::nova(&arquivo.0);
    let mut fluxo = abrir(&arquivo.0);
    b.entregue(&mut fluxo);
    b.reprodutor.formato = HEVC;
    for _ in 0..5 {
        b.retido(&mut fluxo);
    }
    b.reprodutor.formato = produtor::H264;
    b.liberar_idr();
    let (_, quadro) = b.entregue(&mut fluxo);
    assert!(quadro.idr, "de volta ao H.264 só se recomeça num IDR");
}

#[test]
fn sessao_lenta_nao_recebe_p_depois_do_buraco() {
    let arquivo = Arquivo::novo();
    let mut b = Bancada::nova(&arquivo.0);
    let mut fluxo = abrir(&arquivo.0);
    for _ in 0..20 {
        b.passo();
    }
    // O canal encheu com os primeiros; o resto foi descartado.
    for esperado in 0..servidor_rdp::video::FILA {
        assert_eq!(
            b.receber(&mut fluxo).dados,
            b.reprodutor.fita.quadros[esperado]
        );
    }
    assert!(fluxo.quadros.try_recv().is_err());
    b.liberar_idr();
    let (_, quadro) = b.entregue(&mut fluxo);
    assert!(quadro.idr);
}

#[test]
fn arquivo_que_aparece_some_e_volta() {
    let arquivo = Arquivo::novo();
    let mut fluxo = abrir(&arquivo.0);
    std::thread::sleep(Duration::from_millis(50));

    let mut b = Bancada::nova(&arquivo.0);
    for _ in 0..3 {
        b.entregue(&mut fluxo);
    }

    std::fs::remove_file(&arquivo.0).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let marca = b.produtor.ultimo_cliente();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        b.produtor.ultimo_cliente(),
        marca,
        "o mapa antigo foi largado"
    );

    let mut novo = Bancada::nova(&arquivo.0);
    let (indice, quadro) = novo.entregue(&mut fluxo);
    assert!(quadro.idr);
    assert_eq!(indice, 0);
    assert_eq!(novo.entregue(&mut fluxo).0, 1);
}

#[test]
fn recriado_entre_duas_conferencias() {
    let arquivo = Arquivo::novo();
    let mut b = Bancada::nova(&arquivo.0);
    let mut fluxo = abrir(&arquivo.0);
    b.entregue(&mut fluxo);
    std::fs::remove_file(&arquivo.0).unwrap();
    let mut novo = Bancada::nova(&arquivo.0);
    novo.esperar_leitor();
    let (_, quadro) = novo.entregue(&mut fluxo);
    assert!(quadro.idr);
}

#[test]
fn arquivo_truncado_nao_derruba() {
    let arquivo = Arquivo::novo();
    let mut b = Bancada::nova(&arquivo.0);
    let mut fluxo = abrir(&arquivo.0);
    b.entregue(&mut fluxo);
    let alvo = std::fs::OpenOptions::new()
        .write(true)
        .open(&arquivo.0)
        .unwrap();
    alvo.set_len(0).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    drop(b);
    let mut b = Bancada::nova(&arquivo.0);
    let (_, quadro) = b.entregue(&mut fluxo);
    assert!(quadro.idr);
}

#[test]
fn outra_versao_do_protocolo_nao_e_lida() {
    let arquivo = Arquivo::novo();
    let mut produtor = Produtor::criar_com_versao(&arquivo.0, 11).unwrap();
    let mut reprodutor = Reprodutor::novo(fita(), 1920, 1080);
    let mut fluxo = abrir(&arquivo.0);
    reprodutor.passo(&mut produtor, agora()).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(fluxo.quadros.try_recv().is_err());
    assert_eq!(
        produtor.ultimo_cliente(),
        0.0,
        "não se escreve num protocolo desconhecido"
    );
}

#[test]
fn soltar_o_receptor_encerra_o_produtor() {
    let arquivo = Arquivo::novo();
    let b = Bancada::nova(&arquivo.0);
    let fluxo = abrir(&arquivo.0);
    b.esperar_leitor();
    drop(fluxo);
    std::thread::sleep(Duration::from_millis(100));
    let marca = b.produtor.ultimo_cliente();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(b.produtor.ultimo_cliente(), marca);
}

/// Produtor no ritmo real, com perdas e trocas de resolução; a sessão atrasa de
/// vez em quando. Todo P entregue tem de seguir o quadro entregue antes dele.
#[test]
fn contrato_sob_carga() {
    let arquivo = Arquivo::novo();
    let mut produtor = Produtor::criar(&arquivo.0).unwrap();
    let mut reprodutor = Reprodutor::novo(fita(), 1920, 1080);
    reprodutor.perder_a_cada = Some(37);
    let indices: std::collections::HashMap<Vec<u8>, usize> = reprodutor
        .fita
        .quadros
        .iter()
        .cloned()
        .enumerate()
        .map(|(i, q)| (q, i))
        .collect();
    let chaves = reprodutor.fita.chaves.clone();
    let total = chaves.len();
    let mut fluxo = abrir(&arquivo.0);
    let fim = AtomicBool::new(false);

    std::thread::scope(|escopo| {
        escopo.spawn(|| {
            let mut n = 0u32;
            while !fim.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs_f64(1.0 / QPS));
                n += 1;
                if n.is_multiple_of(100) {
                    (reprodutor.largura, reprodutor.altura) = if reprodutor.largura == 1920 {
                        (1280, 720)
                    } else {
                        (1920, 1080)
                    };
                    reprodutor.ir_para_idr();
                }
                reprodutor.passo(&mut produtor, agora()).unwrap();
            }
        });

        let inicio = Instant::now();
        let mut anterior: Option<(usize, u16)> = None;
        let (mut entregues, mut saltos) = (0u32, 0u32);
        while inicio.elapsed() < Duration::from_secs(6) {
            let Ok(quadro) = fluxo.quadros.try_recv() else {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            };
            let indice = indices[&quadro.dados];
            assert_eq!(quadro.idr, chaves[indice]);
            if let Some((antes, largura)) = anterior {
                let seguinte = indice == (antes + 1) % total;
                saltos += u32::from(!seguinte);
                if !quadro.idr {
                    assert!(seguinte, "P {indice} depois de {antes}");
                    assert_eq!(quadro.largura, largura, "P com outra resolução");
                }
            } else {
                assert!(quadro.idr, "o primeiro quadro é um IDR");
            }
            anterior = Some((indice, quadro.largura));
            entregues += 1;
            if entregues % 90 == 0 {
                std::thread::sleep(Duration::from_millis(300));
            }
        }
        fim.store(true, Ordering::Relaxed);
        println!("entregues {entregues}, saltos para IDR {saltos}");
        assert!(entregues > 60, "poucos quadros: {entregues}");
        assert!(saltos > 0, "o teste não provocou buraco");
    });
}
