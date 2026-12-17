#!/bin/sh
# Galgo contra Quijote completo (con MuPDF) en las páginas de la arena. Necesita macOS, python3 y numpy.
#   banco/arena.sh [SEMILLA] [MONSTRUO[:PAGINA]...]
# MuPDF (AGPL) se descarga y se compila solo para medir a Quijote: Galgo no lo usa.
set -e
cd "$(dirname "$0")/.."
semilla=${1:-860008013}
[ $# -gt 0 ] && shift
monstruos=${*:-fractal gigapixel abismo malla infinito infinito:982335 infinito:999999 babel babel:2 oraculo guiones ovillo}
t=target/duelo
mkdir -p $t/out
[ -d $t/arena ] || git clone -q https://github.com/devruso-php-caca/pdf-arena $t/arena
git -C $t/arena checkout -q efc783b
mu=$t/mupdf/mupdf-1.28.7-source
if [ ! -f $mu/build/release/libmupdf.a ]; then
    mkdir -p $t/mupdf
    curl -fsSL https://mupdf.com/downloads/archive/mupdf-1.28.7-source.tar.gz | tar xz -C $t/mupdf
    make -C $mu -j"$(sysctl -n hw.ncpu)" build=release HAVE_X11=no HAVE_GLUT=no libs > $t/mupdf.txt 2>&1 || { tail -20 $t/mupdf.txt; exit 1; }
fi
# Las mismas opciones que medir/arena.py compilar.
cc -std=c11 -O3 -I $mu/include $t/arena/medir/adaptadores/quijote/*.c $mu/build/release/libmupdf.a -lz \
    $mu/build/release/libmupdf-third.a -lm -o $t/quijote_completo
cargo build --release
for m in $monstruos; do
    m=${m%:*}
    f=$t/out/singularidad_$m.pdf
    # El gigapíxel, más pequeño: entero no cabe en la caché de un Mac del CI y se mediría el disco.
    case $m in gigapixel) mas="--lado 30000" ;; *) mas= ;; esac
    [ -f $f ] || python3 $t/arena/generar.py $m --semilla "$semilla" $mas --out $t/out > /dev/null
done
python3 banco/arena.py $t $monstruos
