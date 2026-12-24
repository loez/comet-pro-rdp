# Cópia alterada de picky-krb 0.13.3

Origem: <https://crates.io/crates/picky-krb/0.13.3> (MIT OR Apache-2.0).

Única mudança, em `src/gss_api.rs`: `ApplicationTag0::deserialize` devolve erro
em vez de entrar em pânico. Remover esta cópia quando houver versão corrigida
publicada (veja <https://github.com/Devolutions/picky-rs/pull/637>).
