#!/bin/sh
# Galgo contra kret-pdf-engine, el mejor rival, en las páginas de la arena. Necesita macOS, cmake, python3 y numpy.
#   [PREPARAR=1] banco/arena.sh [SEMILLA] [MONSTRUO[:PAGINA]...]
# kret-pdf-engine (AGPL) se descarga y se compila solo para medirlo: Galgo no lo usa.
set -e
cd "$(dirname "$0")/.."
semilla=${1:-860008013}
[ $# -gt 0 ] && shift
monstruos=${*:-fractal gigapixel abismo malla infinito infinito:982335 infinito:999999 babel babel:2 oraculo firmamento guiones ovillo}
t=target/duelo
mkdir -p $t/out
[ -d $t/arena ] || git clone -q https://github.com/devruso-php-caca/pdf-arena $t/arena
git -C $t/arena fetch -q origin
git -C $t/arena checkout -q 8d0a9bb
# kret-pdf-engine, con su adaptador y la versión que fija la arena.
if [ ! -x $t/kret/kret-pdf-engine ]; then
    cmake -S $t/arena/medir/adaptadores/kret-pdf-engine -B $t/kret -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_RUNTIME_OUTPUT_DIRECTORY="$PWD/$t/kret" > $t/kret.txt 2>&1 &&
        cmake --build $t/kret --parallel >> $t/kret.txt 2>&1 || { tail -20 $t/kret.txt; exit 1; }
fi
cargo build --release
for m in $monstruos; do
    m=${m%:*}
    f=$t/out/singularidad_$m.pdf
    # El gigapíxel, más pequeño: entero no cabe en la caché de un Mac del CI y se mediría el disco.
    case $m in gigapixel) mas="--lado 30000" ;; *) mas= ;; esac
    [ -f $f ] || python3 $t/arena/generar.py $m --semilla "$semilla" $mas --out $t/out > /dev/null
done
# Con PREPARAR=1 solo deja listos los lectores y los PDFs, para medir otra cosa.
[ -n "$PREPARAR" ] || python3 banco/arena.py $t $monstruos
