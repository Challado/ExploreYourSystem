#!/usr/bin/env python3
"""O texto do release de uma versão: a seção dela em NOVIDADES.md.

    python3 tools/novidades.py              confere se a versão de agora tem seção
    python3 tools/novidades.py texto        escreve a seção
    python3 tools/novidades.py texto pasta  e o que baixar, com as somas da pasta

A versão é a do Cargo.toml, e a do programa clássico tem de ser a mesma.
"""

import hashlib
import re
import sys
from pathlib import Path

RAIZ = Path(__file__).resolve().parent.parent

# Os executáveis do release: nome, em que Windows e como dizer isso em inglês.
EXECUTAVEIS = [
    ("exploreyoursystem.exe", "Windows 7 ao 11, 64 bits (o de quase todo mundo)", "Windows 7 to 11, 64-bit (most people)"),
    ("exploreyoursystem-32.exe", "Windows 7 ao 10, 32 bits", "Windows 7 to 10, 32-bit"),
    ("exploreyoursystem-classico.exe", "Windows 95, 98, Me, NT 4, 2000 e XP", "Windows 95, 98, Me, NT 4, 2000 and XP"),
]


def versao(arquivo):
    achada = re.search(r'^version = "([^"]+)"', arquivo.read_text(encoding="utf-8"), re.M)
    return achada.group(1) if achada else sys.exit(f"{arquivo}: sem versão")


def secao(numero):
    partes = re.split(r"^## (.+)$", (RAIZ / "NOVIDADES.md").read_text(encoding="utf-8"), flags=re.M)
    for titulo, texto in zip(partes[1::2], partes[2::2]):
        if titulo.strip() == numero and texto.strip():
            return texto.strip()
    sys.exit(f"NOVIDADES.md não tem a seção da versão {numero}: escreva-a antes de publicar.")


def baixar(pasta):
    linhas = ["", "**Qual baixar / Which one to download**", "", "| | |", "| --- | --- |"]
    linhas += [f"| `{nome}` | {pt}<br>{en} |" for nome, pt, en in EXECUTAVEIS]
    linhas += [
        "",
        "É só baixar e abrir: não tem instalador. Funciona melhor como administrador.",
        "Os executáveis não têm assinatura digital: o Windows pode mostrar o aviso do SmartScreen. Para abrir: Mais informações → Executar assim mesmo.",
        "",
        "Single executable, no installer, 73 languages (machine-translated). The binaries are not code-signed, so SmartScreen may warn you.",
        "",
        "<details><summary>SHA-256</summary>",
        "",
        "```",
    ]
    linhas += [f"{hashlib.sha256((pasta / nome).read_bytes()).hexdigest()}  {nome}" for nome, *_ in EXECUTAVEIS]
    return "\n".join(linhas + ["```", "", "</details>"])


def main():
    numero, classico = versao(RAIZ / "Cargo.toml"), versao(RAIZ / "classico" / "Cargo.toml")
    if numero != classico:
        sys.exit(f"As versões não combinam: {numero} no principal e {classico} no clássico.")
    texto = secao(numero)
    if sys.argv[1:2] == ["texto"]:
        sys.stdout.reconfigure(encoding="utf-8")
        print(texto)
        if len(sys.argv) > 2:
            print(baixar(Path(sys.argv[2])))
    else:
        print(numero)


if __name__ == "__main__":
    main()
