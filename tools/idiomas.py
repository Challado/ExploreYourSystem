#!/usr/bin/env python3
"""Cuida dos catálogos de `idiomas/`.

    python3 tools/idiomas.py              confere todos e diz quanto falta em cada um
    python3 tools/idiomas.py faltam de    lista o que falta traduzir no alemão
    python3 tools/idiomas.py novo xx Nome cria `idiomas/xx.po`, com tudo por traduzir

A versão para os Windows clássicos (`classico/`) aproveita estes catálogos; os
textos que só ela tem ficam em `classico/idiomas/`, e são conferidos junto.

A lista de textos é a de `idiomas/en.po`. Ao criar ou mudar um texto da
interface (sempre em português, no código), acrescente-o ali com a tradução; a
conferência aponta os que ficaram de fora. Como o programa procura os textos
está explicado em `src/lang.rs`; aqui, `chaves` faz a mesma divisão.
"""
import re
import sys
from pathlib import Path

RAIZ = Path(__file__).resolve().parent.parent
PASTA = RAIZ / "idiomas"
CLASSICO = RAIZ / "classico"

LITERAL = re.compile(
    r"""//[^\n]*|/\*.*?\*/|b?r(\#*)".*?"\1|[bc]?"((?:[^"\\]|\\.)*)"|'(?:[^'\\]|\\.[^']*)'""", re.S)
FORMATO = re.compile(r"(?:format|write|writeln|println)!\(\s*(?:[^\",()]+,\s*)?$")

# Começos de frase completados no código, que estão no catálogo já inteiros, e
# o que tem cara de texto mas não aparece na tela.
A_PARTE = re.compile(
    r"Não foi possível abrir( o serviço| o gerenciador para)?$|Não foi possível (parar|iniciar) o serviço$|O Windows recusou a mudança em$"
    r"|Não foi possível \{0\} |\{0\} a sessão de|(Interrupção|Memória total|Disponível): |Preferências do|nada mudou|o mesmo valor|o arquivo provisório|Extensão: $|Extensão:$"
    r"|do enlace$|do provedor$|automático$|[a-z]*\|[A-Z]|(?:save dump|service control manager|windows update agent|application (?:error|hang))$|<\?xml |Content-Type: |Connection: close|Wake on LAN$|full duplex$|prl hyperv|lrpepyh vr|to be filled |default string|not (?:specified|available|applicable)|(?:system|chassis) |no dimm|Geode by |Plug and Play|(?:Maxwell|Phoenix|Slot|Intel) \d$|netsh |control\.exe|\\|\{0\}\\|Explore your System$|SDR \(|Repouso em C$|(?:in|out) (?:al|eax|dx), |Ray |Render |Mesh |Sampler |Work |Rasterizer |Tier |Vulkan |Linux |\{0\} × \{1\} × |Chip de memória$|Default string$|\{0\}(?: \{1\})? × \{\d\},? (?:\{2\} )?k?Hz$")


def sem_escapes(texto):
    texto = re.sub(r"\\\n\s*", "", texto)
    texto = re.sub(r"\\u\{([0-9a-fA-F]+)\}", lambda m: chr(int(m[1], 16)), texto)
    troca = {"n": "\n", "t": "\t", "r": "\r", "0": "\0"}
    texto = re.sub(r"\\x([0-7][0-9a-fA-F])", lambda m: chr(int(m[1], 16)), texto)
    return re.sub(r"\\(.)", lambda m: troca.get(m[1], m[1]), texto)


def modelo(texto):
    """Um texto de `format!` com os lugares numerados: "{a} de {b:.1}" → "{0} de {1}"."""
    saida, numero, i, colado = "", 0, 0, False
    while i < len(texto):
        if texto[i:i + 2] in ("{{", "}}"):
            saida, i, colado = saida + texto[i], i + 2, False
        elif texto[i] == "{":
            fim = texto.find("}", i)
            if not colado:
                saida, numero = saida + "{%d}" % numero, numero + 1
            i, colado = fim + 1, True
        else:
            saida, i, colado = saida + texto[i], i + 1, False
    return saida


def renumera(texto, ordem=None):
    """Numera de novo os lugares a partir de {0}, na ordem dada ou na do texto."""
    ordem = ordem if ordem is not None else list(dict.fromkeys(re.findall(r"\{\d+\}", texto)))
    return re.sub(r"\{\d+\}", lambda m: "{%d}" % ordem.index(m[0]) if m[0] in ordem else m[0], texto), ordem


def chaves(texto):
    """Os pedaços de um texto que se procuram no catálogo."""
    for bloco in re.split(r"\0|\n+|\t|    ", texto):
        bloco = bloco.replace("&", "").replace("\1", "").strip()
        bloco = re.sub(r"^[·;—,]\s+", "", bloco)
        if bloco.startswith("(") and bloco.endswith(")") and bloco.count("(") == 1:
            bloco = bloco[1:-1]
        if re.search(r"[A-Za-zÀ-ú].*[A-Za-zÀ-ú]", re.sub(r"\{\d+\}", "", bloco)):
            yield renumera(bloco)[0]


def textos_do_codigo(pasta):
    """Os textos do código que parecem português de gente (com acento ou espaço)."""
    for arquivo in sorted(pasta.rglob("*.rs")):
        if arquivo.name == "rt.rs":
            continue  # só instruções do processador
        fonte = arquivo.read_text(encoding="utf-8")
        fonte = re.split(r"#\[cfg\(test\)\]\n(?:pub )?mod tests", fonte)[0]
        for m in LITERAL.finditer(fonte):
            if m[2] is None:
                continue
            antes = fonte[max(0, m.start() - 60):m.start()]
            if re.search(r"(?:expect|assert!|get|option|set)\(\s*$", antes):
                continue
            texto = sem_escapes(m[2])
            if FORMATO.search(antes):
                texto = modelo(texto)
            linha = fonte.count("\n", 0, m.start()) + 1
            for chave in chaves(texto):
                if A_PARTE.match(chave):
                    continue
                if re.search(r"[à-úÀ-Ú]", chave) or re.search(r"[a-z]{2,}[.,:;)]? [a-z(]{2,}", re.sub(r"\{\d+\}", "", chave)) or re.fullmatch(r"[A-ZÀ-Ú][a-zà-ú]{3,} (\{0\}|\d):?", chave):
                    yield chave, f"{arquivo.relative_to(RAIZ)}:{linha}"


def ler(caminho):
    """Um `.po` como lista de (original, tradução); o cabeçalho é o primeiro."""
    entradas, campo = [], 0
    for linha in caminho.read_text(encoding="utf-8").splitlines():
        linha = linha.strip()
        if linha.startswith("msgid "):
            entradas.append(["", ""])
            campo, linha = 0, linha[6:]
        elif linha.startswith("msgstr "):
            campo, linha = 1, linha[7:]
        elif not linha.startswith('"'):
            continue
        entradas[-1][campo] += re.sub(r"\\(.)", lambda m: {"n": "\n", "t": "\t"}.get(m[1], m[1]), linha[1:-1])
    return [tuple(e) for e in entradas]


def aspas(texto):
    return '"' + texto.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n").replace("\t", "\\t") + '"'


def gravar(codigo, nome, entradas):
    cabeca = ["Project-Id-Version: Explore your System", f"Language: {codigo}", f"X-Nome: {nome}", "MIME-Version: 1.0",
              "Content-Type: text/plain; charset=UTF-8", "Content-Transfer-Encoding: 8bit"]
    linhas = ['msgid ""', 'msgstr ""'] + [aspas(linha + "\n") for linha in cabeca]
    for original, traducao in entradas:
        linhas += ["", "msgid " + aspas(original), "msgstr " + aspas(traducao)]
    (PASTA / f"{codigo}.po").write_text("\n".join(linhas) + "\n", encoding="utf-8")


def nome_de(entradas):
    return next(linha[8:] for linha in entradas[0][1].splitlines() if linha.startswith("X-Nome: "))


def lugares(texto):
    return sorted(re.findall(r"\{\d+\}", texto))


def conferir(pasta, fontes, outros=()):
    """Confere os catálogos de `pasta`; `outros` são os textos que já estão em outra."""
    ingles = [entrada for entrada in ler(pasta / "en.po") if entrada[0]]
    conhecidos = {original for original, _ in ingles}
    sobra, conhecidos = conhecidos, conhecidos | set(outros)
    erros = 0
    vistos = set()
    for chave, onde in textos_do_codigo(fontes):
        if chave not in conhecidos and re.sub(r" \d$", " {0}", chave.rstrip(":")) not in conhecidos and chave not in vistos:
            vistos.add(chave)
            print(f"{onde}: fora de en.po: {chave!r}")
    for caminho in sorted(pasta.glob("*.po")):
        entradas = ler(caminho)
        nome = nome_de(entradas) if entradas[0][0] == "" else ""
        prontas = 0
        for original, traducao in entradas:
            if original and original not in sobra:
                print(f"{caminho.name}: sobra {original!r}")
            if original and traducao:
                prontas += 1
                if lugares(original) != lugares(traducao):
                    erros += 1
                    print(f"{caminho.name}: lugares trocados em {original!r}: {traducao!r}")
        print(f"{caminho.stem:8} {nome:24} {prontas:5} de {len(ingles)} ({100 * prontas // len(ingles)} %)")
    return erros


def main():
    sys.stdout.reconfigure(encoding="utf-8")  # no Windows, o padrão não tem todas as escritas
    argumentos = sys.argv[1:]
    if argumentos[:1] == ["faltam"]:
        prontas = {original for original, traducao in ler(PASTA / f"{argumentos[1]}.po") if traducao}
        for original, ingles in ler(PASTA / "en.po")[1:]:
            if original not in prontas:
                print(f"{original!r}  ({ingles!r})")
    elif argumentos[:1] == ["novo"]:
        gravar(argumentos[1], " ".join(argumentos[2:]), [(original, "") for original, _ in ler(PASTA / "en.po")[1:]])
    else:
        erros = conferir(PASTA, RAIZ / "src")
        print("\nVersão para os Windows clássicos:")
        erros += conferir(CLASSICO / "idiomas", CLASSICO / "src", [original for original, _ in ler(PASTA / "en.po")])
        sys.exit(1 if erros else 0)


if __name__ == "__main__":
    main()
