#!/usr/bin/env python3
"""Gera src/video/aviso.h264, a imagem de "sem sinal" embutida no servidor.

Dois quadros IDR de 1920x1080 iguais (com idr_pic_id diferentes), com o texto
em letras de 5x7 pontos para não depender de fonte nem do drawtext do ffmpeg.
Precisa de ffmpeg com libx264. Rodar só quando o texto mudar.
"""

import pathlib
import subprocess

LARGURA, ALTURA = 1920, 1080
FUNDO, TEXTO = 24, 215
LETRAS = {
    "A": ".###. #...# #...# ##### #...# #...# #...#",
    "D": "####. #...# #...# #...# #...# #...# ####.",
    "E": "##### #.... #.... ####. #.... #.... #####",
    "G": ".###. #...# #.... #.### #...# #...# .###.",
    "I": "##### ..#.. ..#.. ..#.. ..#.. ..#.. #####",
    "Í": "##### ..#.. ..#.. ..#.. ..#.. ..#.. #####",
    "L": "#.... #.... #.... #.... #.... #.... #####",
    "M": "#...# ##.## #.#.# #.#.# #...# #...# #...#",
    "N": "#...# ##..# #.#.# #..## #...# #...# #...#",
    "O": ".###. #...# #...# #...# #...# #...# .###.",
    "S": ".#### #.... #.... .###. ....# ....# ####.",
    "V": "#...# #...# #...# #...# #...# .#.#. ..#..",
    " ": "..... ..... ..... ..... ..... ..... .....",
}
# Acima da letra, duas linhas de pontos.
ACENTOS = {"Í": "...#. ..#.."}


def escrever(tela, texto, topo, ponto):
    largura = (len(texto) * 6 - 1) * ponto
    esquerda = (LARGURA - largura) // 2
    for posicao, letra in enumerate(texto):
        linhas = [(i, l) for i, l in enumerate(LETRAS[letra].split())]
        linhas += [(i - 3, l) for i, l in enumerate(ACENTOS.get(letra, "").split())]
        for linha, pontos in linhas:
            for coluna, p in enumerate(pontos):
                if p != "#":
                    continue
                x = esquerda + (posicao * 6 + coluna) * ponto
                for y in range(topo + linha * ponto, topo + (linha + 1) * ponto):
                    tela[y * LARGURA + x : y * LARGURA + x + ponto] = bytes([TEXTO]) * ponto


def main():
    tela = bytearray([FUNDO]) * (LARGURA * ALTURA)
    escrever(tela, "SEM SINAL DE VÍDEO", 420, 14)
    escrever(tela, "NO VIDEO SIGNAL", 580, 10)
    saida = pathlib.Path(__file__).resolve().parent.parent / "src/video/aviso.h264"
    cor = "fullrange=on:colorprim=bt709:transfer=bt709:colormatrix=bt709"
    subprocess.run(
        ["ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
         "-f", "rawvideo", "-pix_fmt", "gray", "-s", f"{LARGURA}x{ALTURA}", "-r", "1", "-i", "-",
         "-vf", "scale=out_color_matrix=bt709:out_range=pc,format=yuv420p",
         "-c:v", "libx264", "-profile:v", "high", "-level", "4.2", "-bf", "0", "-crf", "23",
         "-x264-params", f"aud=1:repeat-headers=1:ref=1:keyint=1:{cor}",
         # Sem o SEI com a versão do codificador.
         "-bsf:v", "filter_units=remove_types=6",
         "-f", "h264", str(saida)],
        input=bytes(tela) * 2,
        check=True,
    )
    print(f"gerado: {saida} ({saida.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
