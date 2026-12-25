//! Tabelas e conversões puras: scancode do RDP para evdev, caracteres nos
//! teclados ABNT2 e US-Internacional, coordenadas e mensagens binárias do `/ws` do kvmd.

pub const LCTRL: u16 = 29;
pub const LSHIFT: u16 = 42;
pub const RSHIFT: u16 = 54;
pub const LALT: u16 = 56;
pub const CAPS: u16 = 58;
pub const NUMLOCK: u16 = 69;
pub const ENTER: u16 = 28;
pub const V: u16 = 47;
pub const RWIN: u16 = 126;
pub const LWIN: u16 = 125;
pub const C: u16 = 46;
pub const X: u16 = 45;
pub const TAB: u16 = 15;
pub const BACKSPACE: u16 = 14;
pub const ESPACO: u16 = 57;
pub const RCTRL: u16 = 97;
pub const ALTGR: u16 = 100;
pub const PAUSE: u16 = 119;
pub const END: u16 = 107;
pub const INSERT: u16 = 110;
pub const DELETE: u16 = 111;

/// Scancode (set 1) para código evdev. `None` para o que o kvmd não aceita.
///
/// Não traduz layout: o computador controlado interpreta a posição física.
pub fn evdev(codigo: u8, estendido: bool) -> Option<u16> {
    if estendido {
        return Some(match codigo {
            0x1C => 96,
            0x1D => RCTRL,
            0x20 => 113,
            0x2E => 114,
            0x30 => 115,
            0x35 => 98,
            // O "falso shift" que acompanha algumas teclas.
            0x2A => return None,
            0x36 => RSHIFT,
            0x37 => 99,
            0x38 => ALTGR,
            0x45 => NUMLOCK,
            0x46 => PAUSE,
            0x47 => 102,
            0x48 => 103,
            0x49 => 104,
            0x4B => 105,
            0x4D => 106,
            0x4F => END,
            0x50 => 108,
            0x51 => 109,
            0x52 => INSERT,
            0x53 => DELETE,
            0x5B => 125,
            0x5C => 126,
            0x5D => 127,
            _ => return None,
        });
    }
    Some(match codigo {
        0x01..=0x53 => u16::from(codigo),
        0x54 => 99,
        0x56 => 86, // \ | do ABNT2
        0x57 => 87,
        0x58 => 88,
        0x5A => 190,
        0x70 => 93,
        0x73 => 89, // / ? do ABNT2
        0x79 => 92,
        0x7B => 94,
        0x7D => 124,
        // Ponto do teclado numérico ABNT2: o kvmd não tem KEY_KPCOMMA.
        0x7E => 83,
        _ => return None,
    })
}

/// Um toque de tecla no computador controlado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Toque {
    pub codigo: u16,
    pub shift: bool,
    pub altgr: bool,
}

const fn liso(codigo: u16) -> Toque {
    Toque {
        codigo,
        shift: false,
        altgr: false,
    }
}

const fn com_shift(codigo: u16) -> Toque {
    Toque {
        codigo,
        shift: true,
        altgr: false,
    }
}

const fn com_altgr(codigo: u16) -> Toque {
    Toque {
        codigo,
        shift: false,
        altgr: true,
    }
}

const AGUDO: Toque = liso(26);
const CRASE: Toque = com_shift(26);
const TIL: Toque = liso(40);
const CIRCUNFLEXO: Toque = com_shift(40);
const TREMA: Toque = com_shift(7);

/// (sem shift, com shift, código) das teclas de símbolo e dígito do ABNT2.
const SIMBOLOS: [(char, char, u16); 19] = [
    ('\'', '"', 41),
    ('1', '!', 2),
    ('2', '@', 3),
    ('3', '#', 4),
    ('4', '$', 5),
    ('5', '%', 6),
    ('7', '&', 8),
    ('8', '*', 9),
    ('9', '(', 10),
    ('0', ')', 11),
    ('-', '_', 12),
    ('=', '+', 13),
    ('[', '{', 27),
    (']', '}', 43),
    ('\\', '|', 86),
    (',', '<', 51),
    ('.', '>', 52),
    (';', ':', 53),
    ('/', '?', 89),
];

const COM_ALTGR: [(char, u16); 11] = [
    ('¹', 2),
    ('²', 3),
    ('³', 4),
    ('£', 5),
    ('¢', 6),
    ('¬', 7),
    ('§', 13),
    ('°', 18),
    ('ª', 27),
    ('º', 43),
    ('₢', 46),
];

/// Códigos evdev das letras de `a` a `z`.
const LETRAS: [u16; 26] = [
    30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45,
    21, 44,
];

fn simples(c: char) -> Option<Toque> {
    if c.is_ascii_alphabetic() {
        let codigo = LETRAS[usize::from(c.to_ascii_lowercase() as u8 - b'a')];
        return Some(if c.is_ascii_uppercase() {
            com_shift(codigo)
        } else {
            liso(codigo)
        });
    }
    Some(match c {
        ' ' => liso(ESPACO),
        '\n' | '\r' => liso(ENTER),
        '\t' => liso(TAB),
        '\u{8}' => liso(BACKSPACE),
        'ç' => liso(39),
        'Ç' => com_shift(39),
        '6' => liso(7),
        _ => {
            for &(a, b, codigo) in &SIMBOLOS {
                if c == a {
                    return Some(liso(codigo));
                }
                if c == b {
                    return Some(com_shift(codigo));
                }
            }
            return COM_ALTGR
                .iter()
                .find(|(x, _)| *x == c)
                .map(|&(_, codigo)| com_altgr(codigo));
        }
    })
}

/// Toques que produzem `c` no ABNT2, inclusive com tecla morta. `None` se não houver.
pub fn toques(c: char) -> Option<Vec<Toque>> {
    if let Some(toque) = simples(c) {
        return Some(vec![toque]);
    }
    // Acento solto: tecla morta seguida de espaço.
    let solto = match c {
        '´' => Some(AGUDO),
        '`' => Some(CRASE),
        '~' => Some(TIL),
        '^' => Some(CIRCUNFLEXO),
        '¨' => Some(TREMA),
        _ => None,
    };
    if let Some(morta) = solto {
        return Some(vec![morta, liso(ESPACO)]);
    }
    let grupos: [(Toque, &str, &str); 5] = [
        (AGUDO, "áéíóúýÁÉÍÓÚÝ", "aeiouyAEIOUY"),
        (CRASE, "àèìòùÀÈÌÒÙ", "aeiouAEIOU"),
        (TIL, "ãõñÃÕÑ", "aonAON"),
        (CIRCUNFLEXO, "âêîôûÂÊÎÔÛ", "aeiouAEIOU"),
        (TREMA, "äëïöüÿÄËÏÖÜ", "aeiouyAEIOU"),
    ];
    grupos.iter().find_map(|(morta, acentuadas, bases)| {
        let posicao = acentuadas.chars().position(|x| x == c)?;
        Some(vec![*morta, simples(bases.chars().nth(posicao)?)?])
    })
}

/// (sem shift, com shift, código) das teclas de símbolo e dígito do teclado
/// "Estados Unidos (Internacional)" do Windows (KBDUSX).
const SIMBOLOS_US: [(char, char, u16); 21] = [
    ('`', '~', 41),
    ('1', '!', 2),
    ('2', '@', 3),
    ('3', '#', 4),
    ('4', '$', 5),
    ('5', '%', 6),
    ('6', '^', 7),
    ('7', '&', 8),
    ('8', '*', 9),
    ('9', '(', 10),
    ('0', ')', 11),
    ('-', '_', 12),
    ('=', '+', 13),
    ('[', '{', 26),
    (']', '}', 27),
    (';', ':', 39),
    ('\'', '"', 40),
    ('\\', '|', 43),
    (',', '<', 51),
    ('.', '>', 52),
    ('/', '?', 53),
];

/// Toque da tecla que no US-Internacional leva `c`. Para `'` `"` `` ` `` `~`
/// `^` é só a tecla morta: quem chama decide o que vem depois.
pub fn tecla_us(c: char) -> Option<Toque> {
    // Níveis de AltGr do KBDUSX.
    let (codigo, shift) = match c {
        '€' => (6, false),
        '¿' => (53, false),
        '°' => (39, true),
        '§' => (31, true),
        _ => {
            if c.is_ascii_alphabetic() || matches!(c, ' ' | '\n' | '\r' | '\t' | '\u{8}') {
                return simples(c);
            }
            return SIMBOLOS_US.iter().find_map(|&(a, b, codigo)| {
                if c == a {
                    Some(liso(codigo))
                } else {
                    (c == b).then(|| com_shift(codigo))
                }
            });
        }
    };
    Some(Toque {
        codigo,
        shift,
        altgr: true,
    })
}

/// Posição em pixels para a faixa -32768..32767 do kvmd.
pub fn coordenada(posicao: u16, tamanho: u16) -> i16 {
    let maximo = u32::from(tamanho.max(2)) - 1;
    let posicao = u32::from(posicao).min(maximo);
    let escalado = (posicao * 65535 + maximo / 2) / maximo;
    (i64::from(escalado) - 32768) as i16
}

pub fn msg_tecla(codigo: u16, apertada: bool) -> Vec<u8> {
    let [a, b] = codigo.to_be_bytes();
    vec![1, 0x80 | u8::from(apertada), a, b]
}

pub fn msg_botao(codigo: u16, apertado: bool) -> Vec<u8> {
    let [a, b] = codigo.to_be_bytes();
    vec![2, 0x80 | u8::from(apertado), a, b]
}

pub fn msg_posicao(x: i16, y: i16) -> Vec<u8> {
    let ([a, b], [c, d]) = (x.to_be_bytes(), y.to_be_bytes());
    vec![3, a, b, c, d]
}

pub fn msg_roda(x: i8, y: i8) -> Vec<u8> {
    vec![5, 0, x as u8, y as u8]
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn scancodes() {
        assert_eq!(evdev(0x1E, false), Some(30));
        assert_eq!(evdev(0x27, false), Some(39));
        assert_eq!(evdev(0x56, false), Some(86));
        assert_eq!(evdev(0x73, false), Some(89));
        assert_eq!(evdev(0x7E, false), Some(83));
        assert_eq!(evdev(0x37, true), Some(99));
        assert_eq!(evdev(0x38, true), Some(ALTGR));
        assert_eq!(evdev(0x2A, true), None);
        assert_eq!(evdev(0x00, false), None);
        assert_eq!(evdev(0x55, false), None);
    }

    #[test]
    fn abnt2() {
        assert_eq!(toques('a'), Some(vec![liso(30)]));
        assert_eq!(toques('Z'), Some(vec![com_shift(44)]));
        assert_eq!(toques('?'), Some(vec![com_shift(89)]));
        assert_eq!(toques('ã'), Some(vec![TIL, liso(30)]));
        assert_eq!(toques('É'), Some(vec![AGUDO, com_shift(18)]));
        assert_eq!(toques('~'), Some(vec![TIL, liso(ESPACO)]));
        assert_eq!(toques('6'), Some(vec![liso(7)]));
        assert_eq!(toques('€'), None);
        // Todo o ASCII imprimível tem de ser digitável.
        assert!((' '..='~').all(|c| toques(c).is_some()));
    }

    #[test]
    fn coordenadas() {
        assert_eq!(coordenada(0, 1920), -32768);
        assert_eq!(coordenada(1919, 1920), 32767);
        assert_eq!(coordenada(1079, 1080), 32767);
        assert_eq!(coordenada(5000, 1920), 32767);
        assert_eq!(coordenada(0, 0), -32768);
    }

    #[test]
    fn mensagens() {
        assert_eq!(msg_tecla(30, true), [1, 0x81, 0, 30]);
        assert_eq!(msg_tecla(30, false), [1, 0x80, 0, 30]);
        assert_eq!(msg_posicao(32767, -32768), [3, 0x7f, 0xff, 0x80, 0]);
        assert_eq!(msg_roda(0, -4), [5, 0, 0, 0xfc]);
    }
}
