#!/bin/sh
# Gera o H.264 de teste que faz o papel do capturador do Comet.
# Uso: gerar-video.sh [perfil] [faixa]   perfil: high|main|baseline   faixa: pc|tv
set -eu
perfil="${1:-high}"
faixa="${2:-pc}"
[ "$faixa" = pc ] && full=on || full=off
saida="$(dirname "$0")/../amostras/teste.h264"
mkdir -p "$(dirname "$saida")"

ffmpeg -hide_banner -loglevel error -y \
  -f lavfi -i testsrc2=size=1920x1080:rate=60 -t 10 \
  -vf "scale=out_color_matrix=bt709:out_range=$faixa,format=yuv420p" \
  -c:v libx264 -profile:v "$perfil" -level 4.2 -bf 0 -g 60 \
  -x264-params "aud=1:repeat-headers=1:ref=1:scenecut=0:fullrange=$full:colorprim=bt709:transfer=bt709:colormatrix=bt709" \
  -f h264 "$saida"
echo "gerado: $saida ($perfil, faixa $faixa)"
