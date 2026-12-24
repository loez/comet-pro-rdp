//! Layout do computador controlado, usado para digitar o texto colado.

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
            } else if matches!(c, '\'' | '"' | '`' | '~' | '^') {
                // O espaço solta a tecla morta como caractere comum.
                saida.extend([c, ' ']);
            } else {
                saida.push(c);
            }
        }
        saida
    }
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
    fn abnt2_nao_altera() {
        assert_eq!(Teclado::Abnt2.preparar("Ação 'x'".to_owned()), "Ação 'x'");
    }
}
