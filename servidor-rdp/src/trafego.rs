//! O que um cliente chegou a enviar, visto de fora do TLS.
//!
//! No modo NLA, o IronRDP não diz se o CredSSP falhou por uma senha errada ou
//! porque o cliente foi embora antes de enviá-la. Os cabeçalhos dos registros
//! TLS, que vão às claras, bastam para separar o segundo caso: a prova da
//! senha responde a um desafio do servidor, então é pelo menos a segunda
//! mensagem do cliente. Quem enviou no máximo uma não testou senha nenhuma.
//!
//! A contagem é feita na leitura do socket, antes de o servidor ver os dados:
//! o que ele chegou a processar já está contado. Na dúvida, a falha conta.

use std::cell::RefCell;
use std::collections::HashMap;
use std::net::{Shutdown, SocketAddr};
use std::os::fd::{BorrowedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use socket2::SockRef;
use tracing::debug;

const CHANGE_CIPHER_SPEC: u8 = 20;
const ALERTA: u8 = 21;
const HANDSHAKE: u8 = 22;
const DADOS: u8 = 23;

/// Registro cifrado deste tamanho leva no máximo 8 bytes: é o `close_notify` do
/// TLS 1.3 (19 bytes), que vai como dados, e não comporta nem um `TSRequest`.
const MINUSCULO: usize = 24;

#[derive(Debug, Default)]
struct Contagem {
    cabecalho: [u8; 5],
    no_cabecalho: usize,
    /// Bytes que faltam do quadro ou registro atual.
    resta: usize,
    /// O pedido X.224, anterior ao TLS, já passou.
    x224: bool,
    cifra_trocada: bool,
    /// O `Finished` do TLS 1.2 vai como handshake; o do TLS 1.3, como dados.
    tls12: bool,
    grandes: u32,
    minusculos: u32,
    ilegivel: bool,
    /// O cliente avisou que ia fechar. O TLS encerra a leitura no aviso, sem
    /// que o fim do socket chegue a ser lido.
    avisou: bool,
    saiu: bool,
}

impl Contagem {
    fn ler(&mut self, mut dados: &[u8]) {
        while !dados.is_empty() && !self.ilegivel {
            if self.resta > 0 {
                let n = self.resta.min(dados.len());
                self.resta -= n;
                dados = &dados[n..];
                continue;
            }
            self.cabecalho[self.no_cabecalho] = dados[0];
            self.no_cabecalho += 1;
            dados = &dados[1..];
            // TPKT: versão, reservado e o tamanho total. TLS: tipo, versão e o
            // tamanho do conteúdo.
            let tamanho_do_cabecalho = if self.x224 { 5 } else { 4 };
            if self.no_cabecalho < tamanho_do_cabecalho {
                continue;
            }
            self.no_cabecalho = 0;
            if self.x224 {
                self.registro();
            } else {
                let total = usize::from(u16::from_be_bytes([self.cabecalho[2], self.cabecalho[3]]));
                match total.checked_sub(4) {
                    Some(resta) if self.cabecalho[0] == 3 => self.resta = resta,
                    _ => self.ilegivel = true,
                }
                self.x224 = true;
            }
        }
    }

    fn registro(&mut self) {
        let [tipo, _, _, alto, baixo] = self.cabecalho;
        self.resta = usize::from(u16::from_be_bytes([alto, baixo]));
        match tipo {
            CHANGE_CIPHER_SPEC => self.cifra_trocada = true,
            HANDSHAKE => self.tls12 |= self.cifra_trocada,
            DADOS if self.resta <= MINUSCULO => {
                self.minusculos = self.minusculos.saturating_add(1);
                self.avisou = true;
            }
            DADOS => self.grandes = self.grandes.saturating_add(1),
            ALERTA => self.avisou = true,
            _ => self.ilegivel = true,
        }
    }

    fn desistiu_sem_senha(&self) -> bool {
        // No TLS 1.3, o primeiro registro de dados é o `Finished`.
        let mensagens = self.grandes.saturating_sub(u32::from(!self.tls12));
        (self.saiu || self.avisou) && !self.ilegivel && mensagens <= 1 && self.minusculos <= 1
    }
}

/// O tráfego recebido em uma conexão.
#[derive(Debug, Default)]
pub struct Trafego {
    contagem: Mutex<Contagem>,
    /// O socket da conexão, enquanto ela existir.
    socket: Mutex<Option<RawFd>>,
    par: Option<SocketAddr>,
    avaliado: AtomicBool,
}

thread_local! {
    /// A última conexão cujo socket foi lido ou escrito nesta thread.
    static EM_USO: RefCell<Weak<Trafego>> = const { RefCell::new(Weak::new()) };
}

/// Chamado pelo socket a cada leitura ou escrita.
///
/// O IronRDP não diz de qual conexão é o resultado do CredSSP, e há várias
/// autenticando ao mesmo tempo. Ele avisa logo depois da última leitura ou
/// escrita daquela conexão, sem devolver o controle ao executor: a conexão em
/// uso nesta thread é a do aviso.
pub fn marcar_em_uso(trafego: &Arc<Trafego>) {
    EM_USO.with_borrow_mut(|atual| {
        if !std::ptr::eq(atual.as_ptr(), Arc::as_ptr(trafego)) {
            *atual = Arc::downgrade(trafego);
        }
    });
}

/// A conexão marcada por último nesta thread, se ainda estiver aberta.
pub fn em_uso() -> Option<Arc<Trafego>> {
    EM_USO.with_borrow(Weak::upgrade)
}

impl Trafego {
    fn contagem(&self) -> MutexGuard<'_, Contagem> {
        self.contagem.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn socket(&self) -> MutexGuard<'_, Option<RawFd>> {
        self.socket.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Passa a medir o enlace deste socket, que deve continuar aberto até
    /// [`Self::desligar`].
    pub(crate) fn ligar(&self, socket: RawFd) {
        *self.socket() = Some(socket);
    }

    /// Chamado antes de o socket ser fechado.
    pub(crate) fn desligar(&self) {
        *self.socket() = None;
    }

    /// Aborta a conexão, sem despedida: o que ainda não saiu é descartado e o
    /// cliente, se a rede voltar, vê a conexão cair. `false` se já não há
    /// socket.
    pub fn abortar(&self) -> bool {
        // O cadeado fica preso: o socket não fecha (nem o número é reusado) no meio.
        let socket = self.socket();
        let Some(fd) = *socket else { return false };
        // SAFETY: quem ligou o socket só o fecha depois de `desligar`, que
        // espera este cadeado.
        let fd = unsafe { BorrowedFd::borrow_raw(fd) };
        let socket = SockRef::from(&fd);
        // Com espera zero, o fechamento descarta a fila e manda um RST.
        if let Err(erro) = socket.set_linger(Some(Duration::ZERO)) {
            debug!(%erro, "não foi possível ligar SO_LINGER");
        }
        // Acorda as leituras e escritas paradas, e o IronRDP encerra a sessão.
        socket.shutdown(Shutdown::Both).is_ok()
    }

    /// Há quanto tempo o TCP não recebe nem uma confirmação do cliente.
    /// `None` sem conexão ou fora do Linux.
    pub fn silencio(&self) -> Option<Duration> {
        // O cadeado fica preso durante a consulta: o socket não fecha no meio.
        let socket = self.socket();
        (*socket).and_then(silencio_tcp)
    }

    /// Endereço do cliente.
    pub fn par(&self) -> Option<SocketAddr> {
        self.par
    }

    /// A senha desta conexão já foi conferida (certa ou errada).
    pub fn marcar_avaliado(&self) {
        self.avaliado.store(true, Ordering::Relaxed);
    }

    pub fn avaliado(&self) -> bool {
        self.avaliado.load(Ordering::Relaxed)
    }

    /// Bytes lidos do socket, na ordem.
    pub fn recebeu(&self, dados: &[u8]) {
        self.contagem().ler(dados);
    }

    /// A leitura chegou ao fim: o cliente fechou ou a conexão caiu.
    pub fn encerrou(&self) {
        self.contagem().saiu = true;
    }

    /// O cliente foi embora sem ter enviado a prova de uma senha.
    pub fn desistiu_sem_senha(&self) -> bool {
        self.contagem().desistiu_sem_senha()
    }
}

#[cfg(target_os = "linux")]
fn silencio_tcp(socket: RawFd) -> Option<Duration> {
    // SAFETY: `tcp_info` só tem inteiros, e zero é um valor válido.
    let mut info: libc::tcp_info = unsafe { std::mem::zeroed() };
    let mut tamanho = std::mem::size_of_val(&info) as libc::socklen_t;
    // SAFETY: `info` é válido para escrita de `tamanho` bytes, e quem chama
    // mantém o socket aberto.
    let resultado = unsafe {
        libc::getsockopt(
            socket,
            libc::IPPROTO_TCP,
            libc::TCP_INFO,
            (&raw mut info).cast(),
            &mut tamanho,
        )
    };
    (resultado == 0).then(|| Duration::from_millis(info.tcpi_last_ack_recv.into()))
}

#[cfg(not(target_os = "linux"))]
fn silencio_tcp(_socket: RawFd) -> Option<Duration> {
    None
}

/// Liga o socket aceito ao limite de tentativas, pelo endereço do cliente.
#[derive(Debug, Default, Clone)]
pub struct Trafegos(Arc<Mutex<HashMap<SocketAddr, Weak<Trafego>>>>);

impl Trafegos {
    fn mapa(&self) -> MutexGuard<'_, HashMap<SocketAddr, Weak<Trafego>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn abrir(&self, par: SocketAddr) -> Arc<Trafego> {
        let trafego = Arc::new(Trafego {
            par: Some(par),
            ..Trafego::default()
        });
        let mut mapa = self.mapa();
        // Uma conexão fechada sem chegar ao `on_accept` não fica no mapa.
        mapa.retain(|_, t| t.strong_count() > 0);
        mapa.insert(par, Arc::downgrade(&trafego));
        trafego
    }

    pub fn tomar(&self, par: SocketAddr) -> Option<Arc<Trafego>> {
        self.mapa().remove(&par).and_then(|t| t.upgrade())
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    const X224: [u8; 6] = [3, 0, 0, 6, 0xAA, 0xBB];

    fn registro(tipo: u8, tamanho: u16) -> Vec<u8> {
        let [alto, baixo] = tamanho.to_be_bytes();
        let mut bytes = vec![tipo, 3, 3, alto, baixo];
        bytes.resize(5 + usize::from(tamanho), 0);
        bytes
    }

    fn desistiu(registros: &[(u8, u16)]) -> bool {
        let mut bytes = X224.to_vec();
        for &(tipo, tamanho) in registros {
            bytes.extend(registro(tipo, tamanho));
        }
        // Os cabeçalhos podem chegar partidos.
        let trafego = Trafego::default();
        bytes.chunks(3).for_each(|b| trafego.recebeu(b));
        trafego.encerrou();
        trafego.desistiu_sem_senha()
    }

    const INICIO_13: [(u8, u16); 3] = [(22, 200), (20, 1), (23, 53)];
    const INICIO_12: [(u8, u16); 3] = [(22, 70), (20, 1), (22, 40)];

    #[test]
    fn ate_uma_mensagem_e_um_aviso_nao_e_prova_de_senha() {
        for inicio in [INICIO_13, INICIO_12] {
            assert!(desistiu(&inicio));
            assert!(desistiu(&[&inicio[..], &[(23, 19)]].concat()));
            assert!(desistiu(&[&inicio[..], &[(23, 80), (23, 19)]].concat()));
            assert!(desistiu(&[&inicio[..], &[(23, 80), (21, 26)]].concat()));
        }
    }

    #[test]
    fn sem_fechar_nem_avisar_nao_e_desistencia() {
        let mut bytes = X224.to_vec();
        for (tipo, tamanho) in [INICIO_13[0], INICIO_13[1], INICIO_13[2], (23, 80)] {
            bytes.extend(registro(tipo, tamanho));
        }
        let trafego = Trafego::default();
        trafego.recebeu(&bytes);
        assert!(!trafego.desistiu_sem_senha());
        trafego.recebeu(&registro(23, 19));
        assert!(trafego.desistiu_sem_senha());
    }

    #[test]
    fn duas_mensagens_podem_levar_a_prova() {
        for inicio in [INICIO_13, INICIO_12] {
            assert!(!desistiu(&[&inicio[..], &[(23, 80), (23, 400)]].concat()));
        }
    }

    #[test]
    fn mensagem_picada_em_registros_minusculos_conta() {
        for inicio in [INICIO_13, INICIO_12] {
            assert!(!desistiu(&[&inicio[..], &[(23, 24), (23, 24)]].concat()));
        }
    }

    #[test]
    fn o_que_nao_se_entende_conta() {
        assert!(!desistiu(&[(99, 4)]));
        let trafego = Trafego::default();
        trafego.recebeu(&[0, 9, 0, 9]);
        trafego.encerrou();
        assert!(!trafego.desistiu_sem_senha());
    }
}
