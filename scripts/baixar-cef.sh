#!/bin/bash
# Baixa o CEF empacotado pelo Arch Linux, que traz H.264 e AAC (a compilação
# pública do projeto CEF não traz), confere as assinaturas e o deixa em .cef/.
# Não instala nada no sistema.
set -euo pipefail

CEF=158.0.7
PACOTES=("c/cef/cef-$CEF-2-x86_64" "s/simdutf/simdutf-9.3.3-1-x86_64")
FONTE=https://archive.archlinux.org/packages

cd "$(dirname "$0")/.."
destino=.cef/$CEF/cef_linux_x86_64
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

for pacote in "${PACOTES[@]}"; do
    arquivo=$tmp/$(basename "$pacote").pkg.tar.zst
    echo "baixando $(basename "$pacote")"
    curl -fL --progress-bar -o "$arquivo" "$FONTE/$pacote.pkg.tar.zst"
    curl -fsSL -o "$arquivo.sig" "$FONTE/$pacote.pkg.tar.zst.sig"
    # Falha se a assinatura não for de um empacotador confiável do Arch.
    pacman-key --verify "$arquivo.sig" "$arquivo" >/dev/null 2>&1 ||
        { echo "assinatura inválida: $pacote" >&2; exit 1; }
    tar xf "$arquivo" -C "$tmp" usr
done

novo=$tmp/novo
mkdir "$novo"
cp -r "$tmp"/usr/lib/cef/. "$novo"
cp -r "$tmp"/usr/include/cef/include "$novo"
soname=$(objdump -p "$novo/libcef.so" | awk '/NEEDED.*simdutf/ {print $2}')
cp -L "$tmp/usr/lib/$soname" "$novo"
# O crate `cef` confere a versão por este arquivo.
printf '{"type":"minimal","name":"cef_binary_%s+arch","sha1":""}\n' "$CEF" > "$novo/archive.json"

rm -rf "$destino"
mkdir -p "$(dirname "$destino")"
mv "$novo" "$destino"
echo "pronto: $destino"
