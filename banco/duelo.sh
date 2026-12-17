#!/bin/sh
# Galgo contra Quijote en el gigapíxel. Necesita macOS (Quijote reparte el trabajo con GCD), python3 y numpy.
#   banco/duelo.sh [LADO]
set -e
cd "$(dirname "$0")/.."
lado=${1:-46341}
t=target/duelo
mkdir -p $t
[ -d $t/arena ] || git clone -q https://github.com/devruso-php-caca/pdf-arena $t/arena
git -C $t/arena checkout -q efc783b
q=$t/arena/medir/adaptadores/quijote
awk '/^typedef struct \{/{p=1} /^int imagen_reducir/{p=0} p' $q/imagen.c > $t/reduccion.inc
cc -std=gnu11 -O3 -I $q -I $t banco/quijote.c $q/inflar.c $q/util.c -lz -lm -o $t/quijote
cargo build --release
pdf=$t/singularidad_gigapixel.pdf
[ -f $pdf ] || python3 $t/arena/generar.py gigapixel --lado "$lado" --out $t > /dev/null
ls -l $pdf
for i in 1 2 3 4 5; do
    cat $pdf > /dev/null
    /usr/bin/time -l $t/quijote $pdf $t/q.ppm 2> $t/q.txt
    grep -E 'real|maximum resident' $t/q.txt
    for z in 256 512; do
        /usr/bin/time -l target/release/banco_gigapixel $pdf "$(sysctl -n hw.ncpu)" $z $t/g.ppm 2> $t/g.txt
        grep -E 'real|maximum resident' $t/g.txt
    done
done
cmp $t/q.ppm $t/g.ppm && echo "imagenes iguales"
target/release/banco_nucleo $pdf
