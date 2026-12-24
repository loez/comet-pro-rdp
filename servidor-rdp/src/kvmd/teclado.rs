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
    pub(super) fn keymap(self) -> &'static str {
        match self {
            Self::Abnt2 => "pt-br",
            Self::UsInternacional => "en-us",
        }
    }

    /// Toques que produzem `c` neste layout. `None` se não houver.
    pub(super) fn toques(self, c: char) -> Option<Vec<Toque>> {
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

    /// Adapta o texto para que o computador controlado receba o original.
    pub(super) fn preparar(self, texto: String) -> String {
        if self == Self::Abnt2 {
            return texto;
        }
        let mut saida = String::with_capacity(texto.len());
        for c in texto.chars() {
            let c = match c {
                '‘' | '’' => '\'',
                '“' | '”' => '"',
                '–' | '—' => '-',
                _ => c,
            };
            if let Some((morta, base)) = acentuada(c) {
                saida.extend([morta, base]);
            } else if e_morta(c) {
                // O espaço solta a tecla morta como caractere comum.
                saida.extend([c, ' ']);
            } else {
                saida.push(c);
            }
        }
        saida
    }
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
        Teclado::UsInternacional.preparar(texto.to_owned())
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
        let t = |codigo, shift, altgr| Toque { codigo, shift, altgr };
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
        assert_eq!(Teclado::Abnt2.preparar("Ação 'x'".to_owned()), "Ação 'x'");
    }
}
