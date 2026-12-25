//! Layout do computador controlado, usado para digitar o texto colado e o que
//! o cliente envia como caracteres Unicode.

use super::teclas::{self, Toque};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Teclado {
    #[default]
    Abnt2,
    /// "Estados Unidos (Internacional)" do Windows: `'` `"` `` ` `` `~` `^` são teclas mortas.
    UsInternacional,
}

impl Teclado {
    /// Layout correspondente ao que o cliente RDP informa (`keyboardLayout`,
    /// MS-RDPBCGR 2.2.1.3.2). O idioma fica nos 16 bits de baixo: português do
    /// Brasil é ABNT2 e inglês dos EUA, US-Internacional.
    pub fn do_cliente(layout: u32) -> Option<Self> {
        match layout & 0xffff {
            0x0416 => Some(Self::Abnt2),
            0x0409 => Some(Self::UsInternacional),
            _ => None,
        }
    }

    pub(super) fn keymap(self) -> &'static str {
        match self {
            Self::Abnt2 => "pt-br",
            Self::UsInternacional => "en-us",
        }
    }

    /// Toques que produzem `c` neste layout. `None` se não houver.
    pub(super) fn toques(self, c: char) -> Option<Vec<Toque>> {
        if let Some(troca) = equivalente(c) {
            let toques: Option<Vec<_>> = troca.chars().map(|c| self.toques(c)).collect();
            return toques.map(|t| t.concat());
        }
        if self == Self::Abnt2 {
            return teclas::toques(c);
        }
        if let Some((morta, base)) = acentuada(c) {
            return Some(vec![teclas::tecla_us(morta)?, teclas::tecla_us(base)?]);
        }
        let toque = teclas::tecla_us(c)?;
        Some(if e_morta(c) {
            // O espaço solta a tecla morta como caractere comum.
            vec![toque, teclas::tecla_us(' ')?]
        } else {
            vec![toque]
        })
    }

    /// Adapta o texto para que o computador controlado receba o original, ou o
    /// mais perto disso. Devolve também quantos caracteres não têm como ser
    /// digitados e vão ficar de fora.
    pub(super) fn preparar(self, texto: &str) -> (String, usize) {
        let mut saida = String::with_capacity(texto.len());
        let mut fora = 0;
        for original in texto.chars() {
            let mut troca = [0; 4];
            let troca = equivalente(original).unwrap_or_else(|| original.encode_utf8(&mut troca));
            for c in troca.chars() {
                if !self.colavel(c) {
                    fora += 1;
                    continue;
                }
                match (self, acentuada(c)) {
                    (Self::UsInternacional, Some((morta, base))) => saida.extend([morta, base]),
                    // O espaço solta a tecla morta como caractere comum.
                    (Self::UsInternacional, None) if e_morta(c) => saida.extend([c, ' ']),
                    _ => saida.push(c),
                }
            }
        }
        (saida, fora)
    }

    /// Se o `/hid/print` consegue digitar `c` com o keymap deste layout.
    fn colavel(self, c: char) -> bool {
        match self {
            // O `₢` não está no keymap `pt-br` do kvmd.
            Self::Abnt2 => c != '₢' && teclas::toques(c).is_some(),
            // O keymap `en-us` do kvmd só tem ASCII: `€ ° § ¿` ficam de fora
            // aqui, apesar de o teclado US-Internacional os ter no AltGr.
            Self::UsInternacional => matches!(c, ' '..='~' | '\n' | '\t') || acentuada(c).is_some(),
        }
    }
}

/// Caracteres tipográficos que nenhum dos teclados tem, trocados pelo texto
/// simples correspondente. Os invisíveis somem.
fn equivalente(c: char) -> Option<&'static str> {
    Some(match c {
        // Espaços não separáveis e de larguras especiais.
        '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' => " ",
        // Hífen opcional, largura zero e marca de ordem de bytes.
        '\u{ad}' | '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}' => "",
        '\r' | '\u{2028}' | '\u{2029}' => "\n",
        '‘' | '’' | '‚' | '′' => "'",
        '“' | '”' | '„' | '″' | '«' | '»' => "\"",
        '‐' | '‑' | '‒' | '–' | '—' | '―' | '−' => "-",
        '•' | '‣' | '◦' | '▪' | '●' => "-",
        '…' => "...",
        '→' => "->",
        '←' => "<-",
        '↔' => "<->",
        '⇒' => "=>",
        '≤' => "<=",
        '≥' => ">=",
        '≠' => "!=",
        _ => return None,
    })
}

/// Teclas mortas do US-Internacional.
fn e_morta(c: char) -> bool {
    matches!(c, '\'' | '"' | '`' | '~' | '^')
}

/// Tecla morta e letra que formam o caractere acentuado.
fn acentuada(c: char) -> Option<(char, char)> {
    const TABELA: [(char, &str, &str); 5] = [
        ('\'', "áéíóúýçÁÉÍÓÚÝÇ", "aeiouycAEIOUYC"),
        ('`', "àèìòùÀÈÌÒÙ", "aeiouAEIOU"),
        ('~', "ãõñÃÕÑ", "aonAON"),
        ('^', "âêîôûÂÊÎÔÛ", "aeiouAEIOU"),
        ('"', "äëïöüÿÄËÏÖÜ", "aeiouyAEIOU"),
    ];
    TABELA.iter().find_map(|(morta, acentuadas, bases)| {
        let posicao = acentuadas.chars().position(|a| a == c)?;
        Some((*morta, bases.chars().nth(posicao)?))
    })
}

#[cfg(test)]
mod testes {
    use super::*;

    fn us(texto: &str) -> String {
        Teclado::UsInternacional.preparar(texto).0
    }

    #[test]
    fn link_passa_sem_mudanca() {
        let link = "https://www.example.com/watch?v=AbC123xYz8";
        assert_eq!(us(link), link);
    }

    #[test]
    fn acentos_viram_tecla_morta() {
        assert_eq!(us("Ação à vovô ü"), "A'c~ao `a vov^o \"u");
    }

    #[test]
    fn teclas_mortas_soltas_ganham_espaco() {
        assert_eq!(us(r#"'a' "b" ~ ^ `"#), r#"' a'  " b"  ~  ^  ` "#);
        assert_eq!(us("‘x’"), "' x' ");
    }

    #[test]
    fn toques_no_us_internacional() {
        let toques = |c| Teclado::UsInternacional.toques(c);
        let t = |codigo, shift, altgr| Toque {
            codigo,
            shift,
            altgr,
        };
        let (liso, shift) = (|c| t(c, false, false), |c| t(c, true, false));
        let espaco = liso(57);
        assert_eq!(toques('a'), Some(vec![liso(30)]));
        assert_eq!(toques(';'), Some(vec![liso(39)]));
        assert_eq!(toques('?'), Some(vec![shift(53)]));
        assert_eq!(toques('6'), Some(vec![liso(7)]));
        assert_eq!(toques('\''), Some(vec![liso(40), espaco]));
        assert_eq!(toques('"'), Some(vec![shift(40), espaco]));
        assert_eq!(toques('`'), Some(vec![liso(41), espaco]));
        assert_eq!(toques('~'), Some(vec![shift(41), espaco]));
        assert_eq!(toques('^'), Some(vec![shift(7), espaco]));
        assert_eq!(toques('ã'), Some(vec![shift(41), liso(30)]));
        assert_eq!(toques('É'), Some(vec![liso(40), shift(18)]));
        assert_eq!(toques('ç'), Some(vec![liso(40), liso(46)]));
        assert_eq!(toques('ü'), Some(vec![shift(40), liso(22)]));
        assert_eq!(toques('€'), Some(vec![t(6, false, true)]));
        assert_eq!(toques('°'), Some(vec![t(39, true, true)]));
        assert_eq!(toques('§'), Some(vec![t(31, true, true)]));
        assert_eq!(toques('¿'), Some(vec![t(53, false, true)]));
        assert_eq!(toques('´'), None);
        assert!((' '..='~').all(|c| toques(c).is_some()));
    }

    #[test]
    fn abnt2_nao_altera() {
        assert_eq!(
            Teclado::Abnt2.preparar("Ação 'x'"),
            ("Ação 'x'".to_owned(), 0)
        );
    }

    #[test]
    fn tipografia_vira_texto_simples() {
        let original = "a\u{a0}b\u{202f}c… • d → e\u{200b}f\r\n";
        for layout in [Teclado::Abnt2, Teclado::UsInternacional] {
            // O `\r\n` já chega como `\n`; um `\r` solto também é quebra de linha.
            let (texto, fora) = layout.preparar(&original.replace("\r\n", "\r"));
            assert_eq!((texto.as_str(), fora), ("a b c... - d -> ef\n", 0));
        }
        assert_eq!(
            Teclado::UsInternacional.toques('…').map(|t| t.len()),
            Some(3)
        );
        assert_eq!(Teclado::Abnt2.toques('\u{a0}'), Teclado::Abnt2.toques(' '));
    }

    #[test]
    fn conta_o_que_fica_de_fora() {
        assert_eq!(
            Teclado::UsInternacional.preparar("1€ 2° § ¿ ´ 😀 é"),
            ("1 2     'e".to_owned(), 6)
        );
        assert_eq!(
            Teclado::Abnt2.preparar("§° ₢ 😀 ã"),
            ("§°   ã".to_owned(), 2)
        );
    }
}
