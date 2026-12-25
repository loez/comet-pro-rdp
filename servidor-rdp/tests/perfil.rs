//! Protege o perfil de release.

/// Com `abort`, o `catch_unwind` do `ironrdp-acceptor` não tem efeito.
#[test]
fn release_nao_aborta_em_panico() {
    let manifesto = include_str!("../Cargo.toml");
    assert!(!manifesto.lines().any(|l| {
        l.split('#')
            .next()
            .unwrap_or_default()
            .contains("\"abort\"")
    }));
}
