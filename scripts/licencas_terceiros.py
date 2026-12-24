#!/usr/bin/env python3
"""Junta os avisos de licença das dependências, que acompanham o binário."""

import json
import pathlib
import subprocess

metadados = json.loads(subprocess.check_output([
    "cargo", "metadata", "--format-version", "1", "--locked",
    "--filter-platform", "aarch64-unknown-linux-musl",
    "--manifest-path", "servidor-rdp/Cargo.toml",
]))

print("Licenças das bibliotecas incluídas no binário / Third-party licenses\n")
for pacote in sorted(metadados["packages"], key=lambda p: (p["name"], p["version"])):
    if pacote["name"] == "servidor-rdp":
        continue
    print("=" * 78)
    print(f'{pacote["name"]} {pacote["version"]} - {pacote["license"]}')
    print(pacote.get("repository") or "")
    pasta = pathlib.Path(pacote["manifest_path"]).parent
    for arquivo in sorted(pasta.iterdir()):
        if arquivo.is_file() and arquivo.name.upper().startswith(("LICENSE", "COPYING", "NOTICE")):
            print(f"\n--- {arquivo.name}\n")
            print(arquivo.read_text(errors="replace"))
