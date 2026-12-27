//! Máquina de estados que transforma eventos do RDP em mensagens do kvmd.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ironrdp_server::{KeyboardEvent, MouseButton, MouseEvent};
use tracing::debug;

use super::Teclado;
use super::teclas::{self, Toque};

#[derive(Debug)]
pub enum Evento {
    Teclado(KeyboardEvent),
    Rato(MouseEvent),
    /// Um caractere da colagem que vai como teclas, e não pelo `/hid/print`.
    Caractere(char),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Saida {
    Mensagem(Vec<u8>),
    /// Atalho de colar; os modificadores já foram soltos antes.
    Colar,
}

/// Intervalo mínimo entre dois movimentos enviados ao kvmd (100 Hz).
pub const ENTRE_MOVIMENTOS: Duration = Duration::from_millis(10);

/// Limita os movimentos do ponteiro, guardando só a posição mais nova.
///
/// O movimento relativo não passa por aqui: é repassado como está (e o
/// [`Conversor`], em modo absoluto, o ignora).
#[derive(Default)]
pub struct Ritmo {
    pendente: Option<Evento>,
    /// Antes disto, nenhum outro movimento sai.
    livre_em: Option<Instant>,
}

impl Ritmo {
    /// Devolve o que deve seguir agora, na ordem. O primeiro movimento depois
    /// de uma pausa sai na hora, e o pendente sai antes de botão, roda ou tecla.
    pub fn filtrar(&mut self, eventos: Vec<Evento>, agora: Instant) -> Vec<Evento> {
        let mut saida = Vec::with_capacity(eventos.len() + 1);
        for evento in eventos {
            match evento {
                Evento::Rato(MouseEvent::Move { .. }) => self.pendente = Some(evento),
                Evento::Rato(MouseEvent::RelMove { .. }) => saida.push(evento),
                _ => {
                    saida.extend(self.soltar_pendente(agora));
                    saida.push(evento);
                }
            }
        }
        if self.livre_em.is_none_or(|livre| agora >= livre) {
            saida.extend(self.soltar_pendente(agora));
        }
        saida
    }

    /// Quando enviar o pendente, se houver um.
    pub fn prazo(&self) -> Option<Instant> {
        self.pendente.as_ref().and(self.livre_em)
    }

    /// Entrega o pendente sem esperar o prazo.
    pub fn soltar_pendente(&mut self, agora: Instant) -> Option<Evento> {
        let evento = self.pendente.take()?;
        self.livre_em = Some(agora + ENTRE_MOVIMENTOS);
        Some(evento)
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Leds {
    caps: bool,
    num: bool,
}

pub struct Conversor {
    rolagem: u8,
    /// Layout do computador controlado.
    layout: Teclado,
    teclas: BTreeSet<u16>,
    botoes: BTreeSet<u16>,
    /// Teclas enviadas como outra (Ctrl+Alt+End vira Delete).
    trocadas: BTreeMap<u16, u16>,
    /// Dentro da sequência E1 1D 45 da tecla Pause.
    pausa: bool,
    /// Tecla engolida pelo atalho de colar, à espera de ser solta.
    atalho: Option<u16>,
    /// Com `colar = ctrl-v`: diz se a última cópia foi feita no cliente.
    copia_do_cliente: Option<Arc<AtomicBool>>,
    /// Com `colar = ctrl-v`: ligado aqui ao pedir a colagem e desligado por
    /// quem digita, quando ela acaba.
    colando: Arc<AtomicBool>,
    /// Ctrl apertados no teclado do cliente, mesmo que já soltos no alvo.
    ctrl_no_cliente: BTreeSet<u16>,
    resto_vertical: i32,
    resto_horizontal: i32,
    leds: Option<Leds>,
    /// Sincronismo recebido antes de o kvmd informar os LEDs.
    sincronismo: Option<Leds>,
    saida: Vec<Saida>,
}

impl Conversor {
    pub fn novo(rolagem: u8, layout: Teclado) -> Self {
        Self {
            rolagem,
            layout,
            teclas: BTreeSet::new(),
            botoes: BTreeSet::new(),
            trocadas: BTreeMap::new(),
            pausa: false,
            atalho: None,
            copia_do_cliente: None,
            colando: Arc::default(),
            ctrl_no_cliente: BTreeSet::new(),
            resto_vertical: 0,
            resto_horizontal: 0,
            leds: None,
            sincronismo: None,
            saida: Vec::new(),
        }
    }

    /// Liga o Ctrl+V como atalho de colar. Vale a última cópia: se `do_cliente`
    /// estiver ligado, o texto do cliente é digitado; um Ctrl+C ou Ctrl+X na
    /// sessão o desliga, e o Ctrl+V volta a ir para o alvo.
    ///
    /// Enquanto `colando` estiver ligado, o Ctrl não volta ao alvo, para o texto
    /// digitado não virar atalhos.
    pub fn colar_com_ctrl_v(&mut self, do_cliente: Arc<AtomicBool>, colando: Arc<AtomicBool>) {
        self.copia_do_cliente = Some(do_cliente);
        // Uma sessão nova não herda a colagem da anterior.
        colando.store(false, Ordering::Relaxed);
        self.colando = colando;
    }

    /// Passa a usar o layout da conexão atual.
    pub fn usar_layout(&mut self, layout: Teclado) {
        self.layout = layout;
    }

    pub fn converter(&mut self, evento: Evento, tela: (u16, u16)) -> Vec<Saida> {
        match evento {
            Evento::Teclado(evento) => self.teclado(evento),
            Evento::Rato(evento) => self.rato(evento, tela),
            Evento::Caractere(caractere) => self.caractere(caractere),
        }
        std::mem::take(&mut self.saida)
    }

    /// Estado dos LEDs do computador controlado, vindo do kvmd.
    pub fn leds(&mut self, caps: bool, num: bool) -> Vec<Saida> {
        self.leds = Some(Leds { caps, num });
        if let Some(desejado) = self.sincronismo.take() {
            self.sincronizar(desejado);
        }
        std::mem::take(&mut self.saida)
    }

    /// Há tecla ou botão apertado no computador controlado?
    pub fn apertado(&self) -> bool {
        !self.teclas.is_empty() || !self.botoes.is_empty()
    }

    /// Solta tudo o que estiver apertado.
    pub fn soltar_tudo(&mut self) -> Vec<Saida> {
        self.soltar();
        std::mem::take(&mut self.saida)
    }

    fn mensagem(&mut self, bytes: Vec<u8>) {
        self.saida.push(Saida::Mensagem(bytes));
    }

    fn soltar(&mut self) {
        for codigo in std::mem::take(&mut self.teclas) {
            self.mensagem(teclas::msg_tecla(codigo, false));
        }
        for codigo in std::mem::take(&mut self.botoes) {
            self.mensagem(teclas::msg_botao(codigo, false));
        }
        self.trocadas.clear();
        self.pausa = false;
        self.atalho = None;
    }

    /// Solta tudo e pede a colagem, engolindo a tecla do atalho.
    fn pedir_colagem(&mut self, tecla: u16) {
        self.soltar();
        self.atalho = Some(tecla);
        // Já vale para o resto do lote de eventos, antes de a digitação começar.
        if self.copia_do_cliente.is_some() {
            self.colando.store(true, Ordering::Relaxed);
        }
        self.saida.push(Saida::Colar);
    }

    fn colando(&self) -> bool {
        self.colando.load(Ordering::Relaxed)
    }

    fn tocar(&mut self, codigo: u16) {
        self.mensagem(teclas::msg_tecla(codigo, true));
        self.mensagem(teclas::msg_tecla(codigo, false));
    }

    fn apertar(&mut self, codigo: u16) {
        // Repetições do cliente não passam: o alvo faz a própria repetição.
        if self.teclas.insert(codigo) {
            self.mensagem(teclas::msg_tecla(codigo, true));
        }
    }

    fn liberar(&mut self, codigo: u16) {
        if self.teclas.remove(&codigo) {
            self.mensagem(teclas::msg_tecla(codigo, false));
        }
    }

    /// Trata a tecla apertada no modo `colar = ctrl-v`. `true` se ela virou
    /// o pedido de colar e não deve ir para o alvo.
    fn atalho_ctrl_v(&mut self, evdev: u16) -> bool {
        let Some(do_cliente) = self.copia_do_cliente.clone() else {
            return false;
        };
        if self.ctrl_no_cliente.is_empty() || self.ctrl_no_cliente.contains(&evdev) {
            return false;
        }
        let tem = |codigos: &[u16]| codigos.iter().any(|c| self.teclas.contains(c));
        // Com Alt é AltGr ou outro atalho; com a tecla Windows, também.
        let puro = !tem(&[teclas::LALT, teclas::ALTGR, teclas::LWIN, teclas::RWIN]);
        let shift = tem(&[teclas::LSHIFT, teclas::RSHIFT]);
        let cola = puro && !shift && evdev == teclas::V && do_cliente.load(Ordering::Relaxed);
        // Durante a digitação o Ctrl não volta ao alvo, e a tecla apertada com
        // ele é engolida. Os outros modificadores passam, para Ctrl+Alt+Insert
        // poder cancelar.
        let modificador = [
            teclas::LSHIFT,
            teclas::RSHIFT,
            teclas::LALT,
            teclas::ALTGR,
            teclas::LWIN,
            teclas::RWIN,
        ]
        .contains(&evdev);
        if !cola && !modificador && self.colando() {
            return true;
        }
        let copia = evdev == teclas::C || !shift && matches!(evdev, teclas::X | teclas::INSERT);
        if puro && copia {
            do_cliente.store(false, Ordering::Relaxed);
        }
        if cola {
            self.pedir_colagem(evdev);
            return true;
        }
        if self.colando() {
            return false;
        }
        // Uma colagem anterior soltou o Ctrl no alvo, mas o usuário o mantém
        // apertado: devolve antes da tecla.
        for codigo in self.ctrl_no_cliente.clone() {
            self.apertar(codigo);
        }
        false
    }

    fn ctrl_e_alt(&self) -> bool {
        let tem = |a, b| self.teclas.contains(&a) || self.teclas.contains(&b);
        tem(teclas::LCTRL, teclas::RCTRL) && tem(teclas::LALT, teclas::ALTGR)
    }

    fn teclado(&mut self, evento: KeyboardEvent) {
        match evento {
            KeyboardEvent::Pressed {
                code,
                extended,
                extended1,
            } => self.tecla(code, extended, extended1, true),
            KeyboardEvent::Released {
                code,
                extended,
                extended1,
            } => self.tecla(code, extended, extended1, false),
            KeyboardEvent::UnicodePressed(unidade) => self.unicode(unidade),
            KeyboardEvent::UnicodeReleased(_) => {}
            KeyboardEvent::Synchronize(flags) => {
                self.soltar();
                self.ctrl_no_cliente.clear();
                // MS-RDPBCGR 2.2.8.1.1.3.1.1.5: NumLock é 0x2, CapsLock é 0x4.
                let desejado = Leds {
                    num: flags.bits() & 0x2 != 0,
                    caps: flags.bits() & 0x4 != 0,
                };
                if self.leds.is_some() {
                    self.sincronizar(desejado);
                } else {
                    self.sincronismo = Some(desejado);
                }
            }
        }
    }

    fn sincronizar(&mut self, desejado: Leds) {
        let Some(atual) = self.leds else { return };
        if atual.caps != desejado.caps {
            self.tocar(teclas::CAPS);
        }
        if atual.num != desejado.num {
            self.tocar(teclas::NUMLOCK);
        }
        // Supõe que o toque fez efeito até o kvmd informar o contrário.
        self.leds = Some(desejado);
    }

    fn tecla(&mut self, codigo: u8, estendido: bool, estendido1: bool, apertada: bool) {
        if estendido1 {
            if codigo == 0x1D && apertada {
                self.pausa = true;
            }
            return;
        }
        if self.pausa && codigo == 0x45 && !estendido {
            if apertada {
                self.tocar(teclas::PAUSE);
            } else {
                self.pausa = false;
            }
            return;
        }
        let Some(evdev) = teclas::evdev(codigo, estendido) else {
            debug!(codigo, estendido, "scancode ignorado");
            return;
        };

        if matches!(evdev, teclas::LCTRL | teclas::RCTRL) {
            if apertada {
                self.ctrl_no_cliente.insert(evdev);
            } else {
                self.ctrl_no_cliente.remove(&evdev);
            }
        }

        // Nem repetição nem um novo aperto do Ctrl chegam ao alvo enquanto o
        // texto é digitado.
        if apertada && self.colando() && matches!(evdev, teclas::LCTRL | teclas::RCTRL) {
            return;
        }

        // Ctrl+Alt+Insert, ou Ctrl+Alt+Shift+V nos teclados sem Insert (Mac).
        if self.atalho == Some(evdev) {
            if !apertada {
                self.atalho = None;
            }
            return;
        }
        let shift = self.teclas.contains(&teclas::LSHIFT) || self.teclas.contains(&teclas::RSHIFT);
        // Durante a digitação o Ctrl só existe no cliente.
        let cancela = self.colando()
            && !self.ctrl_no_cliente.is_empty()
            && (self.teclas.contains(&teclas::LALT) || self.teclas.contains(&teclas::ALTGR));
        if apertada
            && (evdev == teclas::INSERT || (evdev == teclas::V && shift))
            && (cancela || self.ctrl_e_alt())
        {
            self.pedir_colagem(evdev);
            return;
        }

        if apertada && self.copia_do_cliente.is_some() && self.atalho_ctrl_v(evdev) {
            return;
        }

        if apertada {
            let enviado = if evdev == teclas::END && self.ctrl_e_alt() {
                self.trocadas.insert(evdev, teclas::DELETE);
                teclas::DELETE
            } else {
                self.trocadas.get(&evdev).copied().unwrap_or(evdev)
            };
            self.apertar(enviado);
        } else {
            let enviado = self.trocadas.remove(&evdev).unwrap_or(evdev);
            self.liberar(enviado);
        }
    }

    /// Texto vindo de teclado virtual: digitado no layout do alvo.
    fn unicode(&mut self, unidade: u16) {
        // Metades de par substituto não têm tecla; `from_u32` as rejeita.
        if let Some(caractere) = char::from_u32(u32::from(unidade)) {
            self.caractere(caractere);
        }
    }

    fn caractere(&mut self, caractere: char) {
        let Some(toques) = self.layout.toques(caractere) else {
            debug!("caractere sem tecla no layout");
            return;
        };
        // Só o que mudaria o caractere é solto por um instante: Shift e AltGr
        // (com o Ctrl que o Windows junta a ele). Ctrl, Alt e Windows sozinhos
        // indicam um atalho e continuam apertados.
        let altgr_preso = self.teclas.contains(&teclas::ALTGR);
        let presos: Vec<u16> = [teclas::LSHIFT, teclas::RSHIFT, teclas::ALTGR, teclas::LCTRL]
            .into_iter()
            .filter(|&m| self.teclas.contains(&m) && (m != teclas::LCTRL || altgr_preso))
            .collect();
        for &codigo in &presos {
            self.mensagem(teclas::msg_tecla(codigo, false));
        }
        let caps = self.leds.is_some_and(|l| l.caps);
        for Toque {
            codigo,
            mut shift,
            altgr,
        } in toques
        {
            // Com CapsLock, o alvo inverte o shift das letras.
            // O código 39 é o `ç` no ABNT2, mas o `;` no US.
            let letra = !altgr
                && (matches!(codigo, 16..=25 | 30..=38 | 44..=50)
                    || (codigo == 39 && self.layout == Teclado::Abnt2));
            shift ^= caps && letra;
            let modificadores = [(shift, teclas::LSHIFT), (altgr, teclas::ALTGR)];
            for (usar, m) in modificadores {
                if usar {
                    self.mensagem(teclas::msg_tecla(m, true));
                }
            }
            self.tocar(codigo);
            for (usar, m) in modificadores {
                if usar {
                    self.mensagem(teclas::msg_tecla(m, false));
                }
            }
        }
        for codigo in presos {
            self.mensagem(teclas::msg_tecla(codigo, true));
        }
    }

    fn posicao(&mut self, x: u16, y: u16, (largura, altura): (u16, u16)) {
        self.mensagem(teclas::msg_posicao(
            teclas::coordenada(x, largura),
            teclas::coordenada(y, altura),
        ));
    }

    fn botao(&mut self, botao: MouseButton, apertado: bool) {
        let codigo = match botao {
            MouseButton::Left => 272,
            MouseButton::Right => 273,
            MouseButton::Middle => 274,
            MouseButton::X1 => 278,
            MouseButton::X2 => 277,
            _ => return,
        };
        if apertado {
            self.botoes.insert(codigo);
        } else {
            self.botoes.remove(&codigo);
        }
        self.mensagem(teclas::msg_botao(codigo, apertado));
    }

    fn rato(&mut self, evento: MouseEvent, tela: (u16, u16)) {
        match evento {
            MouseEvent::Move { x, y } => self.posicao(x, y, tela),
            MouseEvent::Button {
                x,
                y,
                button,
                pressed,
            } => {
                self.posicao(x, y, tela);
                self.botao(button, pressed);
            }
            // Modo absoluto: o deslocamento relativo é ignorado.
            MouseEvent::ButtonRel {
                button, pressed, ..
            } => self.botao(button, pressed),
            MouseEvent::VerticalScroll { value } => self.rodar(0, i32::from(value)),
            MouseEvent::HorizontalScroll { value } => self.rodar(i32::from(value), 0),
            // Canal de entrada avançada (FreeRDP): as mesmas unidades em ponto
            // fixo 16.16.
            MouseEvent::Scroll { x, y } => self.rodar(x / 0x1_0000, y / 0x1_0000),
            _ => {}
        }
    }

    /// 120 unidades do RDP são um clique da roda, que vale `rolagem` unidades
    /// HID. Cada unidade sai assim que há giro para ela, sem esperar o clique
    /// inteiro, e o resto acumula.
    fn rodar(&mut self, x: i32, y: i32) {
        let unidades = i32::from(self.rolagem);
        let passo = |resto: &mut i32, valor: i32| {
            // Limite contra valores absurdos vindos da rede.
            // O resto fica em 1/120 de unidade HID, para o total não mudar.
            *resto += valor.clamp(-12_000, 12_000) * unidades;
            let prontas = *resto / 120;
            *resto %= 120;
            prontas.clamp(-127, 127) as i8
        };
        let dx = passo(&mut self.resto_horizontal, x);
        let dy = passo(&mut self.resto_vertical, y);
        if dx != 0 || dy != 0 {
            self.mensagem(teclas::msg_roda(dx, dy));
        }
    }
}

#[cfg(test)]
mod testes {
    use super::teclas::{msg_botao, msg_posicao, msg_roda, msg_tecla};
    use super::*;

    const TELA: (u16, u16) = (1920, 1080);

    fn k(c: &mut Conversor, code: u8, extended: bool, apertada: bool) -> Vec<Saida> {
        let evento = if apertada {
            KeyboardEvent::Pressed {
                code,
                extended,
                extended1: false,
            }
        } else {
            KeyboardEvent::Released {
                code,
                extended,
                extended1: false,
            }
        };
        c.converter(Evento::Teclado(evento), TELA)
    }

    fn m(v: &[(u16, bool)]) -> Vec<Saida> {
        v.iter()
            .map(|&(c, a)| Saida::Mensagem(msg_tecla(c, a)))
            .collect()
    }

    fn sinc(c: &mut Conversor, bits: u8) -> Vec<Saida> {
        let flags = ironrdp_pdu::input::fast_path::SynchronizeFlags::from_bits_retain(bits);
        c.converter(Evento::Teclado(KeyboardEvent::Synchronize(flags)), TELA)
    }

    #[test]
    fn repeticao_nao_passa() {
        let mut c = Conversor::novo(4, Teclado::Abnt2);
        assert_eq!(k(&mut c, 0x1E, false, true), m(&[(30, true)]));
        assert_eq!(k(&mut c, 0x1E, false, true), vec![]);
        assert_eq!(k(&mut c, 0x1E, false, false), m(&[(30, false)]));
        assert_eq!(k(&mut c, 0x1E, false, false), vec![]);
    }

    #[test]
    fn pause_nao_vaza_ctrl_nem_numlock() {
        let mut c = Conversor::novo(4, Teclado::Abnt2);
        let mut saida = Vec::new();
        for evento in [
            KeyboardEvent::Pressed {
                code: 0x1D,
                extended: false,
                extended1: true,
            },
            KeyboardEvent::Pressed {
                code: 0x45,
                extended: false,
                extended1: false,
            },
            KeyboardEvent::Released {
                code: 0x1D,
                extended: false,
                extended1: true,
            },
            KeyboardEvent::Released {
                code: 0x45,
                extended: false,
                extended1: false,
            },
        ] {
            saida.extend(c.converter(Evento::Teclado(evento), TELA));
        }
        assert_eq!(saida, m(&[(119, true), (119, false)]));
        // Depois disso o NumLock volta a ser ele mesmo.
        assert_eq!(k(&mut c, 0x45, false, true), m(&[(69, true)]));
    }

    #[test]
    fn atalho_de_colar_solta_os_modificadores() {
        let mut c = Conversor::novo(4, Teclado::Abnt2);
        k(&mut c, 0x1D, false, true);
        k(&mut c, 0x38, false, true);
        let mut esperado = m(&[(29, false), (56, false)]);
        esperado.push(Saida::Colar);
        assert_eq!(k(&mut c, 0x52, true, true), esperado);
        // Repetição e soltura do Insert e dos modificadores não geram nada.
        assert_eq!(k(&mut c, 0x52, true, true), vec![]);
        assert_eq!(k(&mut c, 0x52, true, false), vec![]);
        assert_eq!(k(&mut c, 0x1D, false, false), vec![]);
        assert_eq!(k(&mut c, 0x52, true, true), m(&[(110, true)]));
    }

    #[test]
    fn ctrl_alt_end_vira_delete() {
        let mut c = Conversor::novo(4, Teclado::Abnt2);
        k(&mut c, 0x1D, false, true);
        k(&mut c, 0x38, false, true);
        assert_eq!(k(&mut c, 0x4F, true, true), m(&[(111, true)]));
        assert_eq!(k(&mut c, 0x4F, true, false), m(&[(111, false)]));
    }

    #[test]
    fn sincronismo_solta_tudo_e_ajusta_travas() {
        let mut c = Conversor::novo(4, Teclado::Abnt2);
        k(&mut c, 0x2A, false, true);
        // LEDs ainda desconhecidos: só solta e guarda o desejo.
        assert_eq!(sinc(&mut c, 0x4), m(&[(42, false)]));
        assert_eq!(c.leds(false, false), m(&[(58, true), (58, false)]));
        assert_eq!(sinc(&mut c, 0x4), vec![]);
        assert_eq!(sinc(&mut c, 0x6), m(&[(69, true), (69, false)]));
    }

    #[test]
    fn unicode_com_tecla_morta_e_capslock() {
        let mut c = Conversor::novo(4, Teclado::Abnt2);
        let u = |c: &mut Conversor, ch: char| {
            c.converter(
                Evento::Teclado(KeyboardEvent::UnicodePressed(ch as u16)),
                TELA,
            )
        };
        assert_eq!(
            u(&mut c, 'ã'),
            m(&[(40, true), (40, false), (30, true), (30, false)])
        );
        c.leds(true, false);
        assert_eq!(
            u(&mut c, 'a'),
            m(&[(42, true), (30, true), (30, false), (42, false)])
        );
        k(&mut c, 0x2A, false, true);
        assert_eq!(
            u(&mut c, '1'),
            m(&[(42, false), (2, true), (2, false), (42, true)])
        );
        // Ctrl preso continua preso: é um atalho.
        k(&mut c, 0x2A, false, false);
        k(&mut c, 0x1D, false, true);
        assert_eq!(u(&mut c, '2'), m(&[(3, true), (3, false)]));
    }

    #[test]
    fn unicode_no_us_internacional() {
        let mut c = Conversor::novo(4, Teclado::UsInternacional);
        let u = |c: &mut Conversor, ch: char| {
            c.converter(
                Evento::Teclado(KeyboardEvent::UnicodePressed(ch as u16)),
                TELA,
            )
        };
        assert_eq!(
            u(&mut c, 'ã'),
            m(&[
                (42, true),
                (41, true),
                (41, false),
                (42, false),
                (30, true),
                (30, false)
            ])
        );
        assert_eq!(
            u(&mut c, '\''),
            m(&[(40, true), (40, false), (57, true), (57, false)])
        );
        // CapsLock inverte as letras, inclusive depois da tecla morta, mas não o `;`.
        c.leds(true, false);
        assert_eq!(u(&mut c, ';'), m(&[(39, true), (39, false)]));
        assert_eq!(
            u(&mut c, 'é'),
            m(&[
                (40, true),
                (40, false),
                (42, true),
                (18, true),
                (18, false),
                (42, false)
            ])
        );
        // O Shift preso pelo usuário é solto durante o caractere.
        c.leds(false, false);
        k(&mut c, 0x2A, false, true);
        assert_eq!(
            u(&mut c, '€'),
            m(&[
                (42, false),
                (100, true),
                (6, true),
                (6, false),
                (100, false),
                (42, true)
            ])
        );
    }

    #[test]
    fn roda_da_entrada_avancada_vem_em_ponto_fixo() {
        let mut c = Conversor::novo(4, Teclado::Abnt2);
        let um_clique = MouseEvent::Scroll {
            x: 0,
            y: -120 * 0x1_0000,
        };
        assert_eq!(
            c.converter(Evento::Rato(um_clique), TELA),
            m(&[])
                .into_iter()
                .chain([Saida::Mensagem(msg_roda(0, -4))])
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn roda_acumula_fracoes() {
        let mut c = Conversor::novo(4, Teclado::Abnt2);
        let r = |c: &mut Conversor, value| {
            c.converter(Evento::Rato(MouseEvent::VerticalScroll { value }), TELA)
        };
        assert_eq!(r(&mut c, 29), vec![]);
        assert_eq!(r(&mut c, 1), vec![Saida::Mensagem(msg_roda(0, 1))]);
        assert_eq!(r(&mut c, 90), vec![Saida::Mensagem(msg_roda(0, 3))]);
        assert_eq!(r(&mut c, -120), vec![Saida::Mensagem(msg_roda(0, -4))]);
        assert_eq!(r(&mut c, i16::MAX), vec![Saida::Mensagem(msg_roda(0, 127))]);
    }

    #[test]
    fn roda_em_passos_finos_mantem_o_giro_total() {
        for (rolagem, valor) in [(4, 7_i16), (4, -13), (3, 11), (1, 50)] {
            let mut c = Conversor::novo(rolagem, Teclado::Abnt2);
            let mut total = 0_i32;
            for _ in 0..120 {
                let evento = Evento::Rato(MouseEvent::VerticalScroll { value: valor });
                for saida in c.converter(evento, TELA) {
                    let Saida::Mensagem(bytes) = saida else {
                        panic!("saída inesperada")
                    };
                    total += i32::from(bytes[3] as i8);
                }
            }
            // 120 eventos de `valor` são `valor` cliques.
            assert_eq!(total, i32::from(valor) * i32::from(rolagem));
        }
    }

    #[test]
    fn botao_leva_a_posicao() {
        let mut c = Conversor::novo(4, Teclado::Abnt2);
        let e = MouseEvent::Button {
            x: 0,
            y: 1079,
            button: MouseButton::X1,
            pressed: true,
        };
        assert_eq!(
            c.converter(Evento::Rato(e), TELA),
            vec![
                Saida::Mensagem(msg_posicao(-32768, 32767)),
                Saida::Mensagem(msg_botao(278, true))
            ]
        );
        assert_eq!(
            c.soltar_tudo(),
            vec![Saida::Mensagem(msg_botao(278, false))]
        );
    }

    fn mover(x: u16) -> Evento {
        Evento::Rato(MouseEvent::Move { x, y: 0 })
    }

    /// `x` de cada movimento; -1 para o resto.
    fn resumo(eventos: &[Evento]) -> Vec<i32> {
        eventos
            .iter()
            .map(|e| match e {
                Evento::Rato(MouseEvent::Move { x, .. }) => i32::from(*x),
                _ => -1,
            })
            .collect()
    }

    #[test]
    fn primeiro_movimento_sai_na_hora_e_o_ultimo_no_prazo() {
        let (mut r, t) = (Ritmo::default(), Instant::now());
        let ms = Duration::from_millis;
        assert_eq!(resumo(&r.filtrar(vec![mover(1)], t)), [1]);
        assert_eq!(r.prazo(), None);
        assert!(r.filtrar(vec![mover(2)], t + ms(1)).is_empty());
        assert!(r.filtrar(vec![mover(3)], t + ms(2)).is_empty());
        assert_eq!(r.prazo(), Some(t + ms(10)));
        let pendente = r.soltar_pendente(t + ms(10)).unwrap();
        assert_eq!(resumo(&[pendente]), [3]);
        assert_eq!(r.prazo(), None);
        // Depois de ocioso, volta a sair na hora.
        assert_eq!(resumo(&r.filtrar(vec![mover(4)], t + ms(50))), [4]);
    }

    #[test]
    fn a_taxa_fica_em_cem_por_segundo() {
        let (mut r, t) = (Ritmo::default(), Instant::now());
        let mut enviados = Vec::new();
        // Um segundo de um mouse a 1000 Hz, com o relógio da sessão.
        for i in 0..1000_u16 {
            let agora = t + Duration::from_millis(u64::from(i));
            if r.prazo().is_some_and(|p| agora >= p) {
                enviados.extend(r.soltar_pendente(agora));
            }
            enviados.extend(r.filtrar(vec![mover(i)], agora));
        }
        enviados.extend(r.soltar_pendente(t + Duration::from_secs(1)));
        assert!((99..=102).contains(&enviados.len()), "{}", enviados.len());
        assert_eq!(resumo(&enviados).last(), Some(&999));
    }

    #[test]
    fn o_pendente_sai_antes_de_botao_roda_e_tecla() {
        let (mut r, t) = (Ritmo::default(), Instant::now());
        r.filtrar(vec![mover(1)], t);
        let outros = [
            Evento::Teclado(KeyboardEvent::UnicodeReleased(0)),
            Evento::Rato(MouseEvent::VerticalScroll { value: 1 }),
            Evento::Rato(MouseEvent::ButtonRel {
                x: 0,
                y: 0,
                button: MouseButton::Left,
                pressed: true,
            }),
        ];
        for (x, outro) in (2..).zip(outros) {
            let saida = r.filtrar(vec![mover(x), outro], t);
            assert_eq!(resumo(&saida), [i32::from(x), -1]);
            assert_eq!(r.prazo(), None);
        }
        // O movimento relativo passa inteiro, sem mexer no pendente.
        let relativo = || Evento::Rato(MouseEvent::RelMove { x: 3, y: 4 });
        let saida = r.filtrar(vec![mover(9), relativo(), relativo()], t);
        assert_eq!(saida.len(), 2);
        assert!(r.prazo().is_some());
    }

    #[test]
    fn ctrl_v_digita_so_quando_a_ultima_copia_e_do_cliente() {
        let do_cliente = Arc::new(AtomicBool::new(true));
        let mut c = Conversor::novo(4, Teclado::Abnt2);
        let colando = Arc::new(AtomicBool::new(false));
        c.colar_com_ctrl_v(Arc::clone(&do_cliente), Arc::clone(&colando));
        let tecla = |c: &mut Conversor, codigo, apertada| {
            let (extended, extended1) = (false, false);
            let evento = if apertada {
                KeyboardEvent::Pressed {
                    code: codigo,
                    extended,
                    extended1,
                }
            } else {
                KeyboardEvent::Released {
                    code: codigo,
                    extended,
                    extended1,
                }
            };
            c.converter(Evento::Teclado(evento), (1920, 1080))
        };
        let (ctrl, x, c_, v) = (0x1D, 0x2D, 0x2E, 0x2F);

        tecla(&mut c, ctrl, true);
        assert_eq!(tecla(&mut c, v, true).last(), Some(&Saida::Colar));
        assert!(tecla(&mut c, v, false).is_empty());
        colando.store(false, Ordering::Relaxed);
        // Sem soltar o Ctrl, um segundo V cola de novo.
        assert!(tecla(&mut c, v, true).contains(&Saida::Colar));
        tecla(&mut c, v, false);
        colando.store(false, Ordering::Relaxed);
        // E um Ctrl+X leva o Ctrl de volta ao alvo.
        let saidas = tecla(&mut c, x, true);
        assert_eq!(
            saidas,
            [
                Saida::Mensagem(teclas::msg_tecla(teclas::LCTRL, true)),
                Saida::Mensagem(teclas::msg_tecla(teclas::X, true)),
            ]
        );
        assert!(!do_cliente.load(Ordering::Relaxed));
        tecla(&mut c, x, false);
        // A cópia agora é do alvo: o Ctrl+V vai para ele.
        assert_eq!(
            tecla(&mut c, v, true),
            [Saida::Mensagem(teclas::msg_tecla(teclas::V, true))]
        );
        tecla(&mut c, v, false);
        do_cliente.store(true, Ordering::Relaxed);
        assert!(tecla(&mut c, v, true).contains(&Saida::Colar));
        tecla(&mut c, v, false);
        colando.store(false, Ordering::Relaxed);
        tecla(&mut c, c_, true);
        assert!(!do_cliente.load(Ordering::Relaxed));
    }

    #[test]
    fn durante_a_colagem_o_ctrl_nao_volta_ao_alvo() {
        let do_cliente = Arc::new(AtomicBool::new(true));
        let colando = Arc::new(AtomicBool::new(false));
        let mut c = Conversor::novo(4, Teclado::Abnt2);
        c.colar_com_ctrl_v(Arc::clone(&do_cliente), Arc::clone(&colando));
        let (ctrl, alt, a, x, v) = (0x1D, 0x38, 0x1E, 0x2D, 0x2F);

        k(&mut c, ctrl, false, true);
        assert_eq!(k(&mut c, v, false, true).last(), Some(&Saida::Colar));
        k(&mut c, v, false, false);
        // Repetição do Ctrl, outra tecla com ele e um Ctrl novo: nada vai.
        assert_eq!(k(&mut c, ctrl, false, true), vec![]);
        assert_eq!(k(&mut c, x, false, true), vec![]);
        assert_eq!(k(&mut c, x, false, false), vec![]);
        assert!(do_cliente.load(Ordering::Relaxed));
        k(&mut c, ctrl, false, false);
        assert_eq!(k(&mut c, ctrl, true, true), vec![]);
        assert_eq!(k(&mut c, a, false, true), vec![]);
        k(&mut c, a, false, false);
        // Sem Ctrl, a tecla é ela mesma.
        k(&mut c, ctrl, true, false);
        assert_eq!(k(&mut c, a, false, true), m(&[(30, true)]));
        k(&mut c, a, false, false);
        // Ctrl+V e Ctrl+Alt+Insert ainda cancelam.
        k(&mut c, ctrl, false, true);
        assert_eq!(k(&mut c, v, false, true), vec![Saida::Colar]);
        k(&mut c, v, false, false);
        assert_eq!(k(&mut c, alt, false, true), m(&[(56, true)]));
        assert!(k(&mut c, 0x52, true, true).contains(&Saida::Colar));
        k(&mut c, 0x52, true, false);
        k(&mut c, alt, false, false);
        // Terminada a digitação, o Ctrl segurado volta com a próxima tecla.
        colando.store(false, Ordering::Relaxed);
        assert_eq!(k(&mut c, x, false, true), m(&[(29, true), (45, true)]));
    }
}
