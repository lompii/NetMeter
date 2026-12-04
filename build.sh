#!/bin/sh
# Сборка под Windows (x86_64-pc-windows-gnu, нужен mingw-w64):
# сначала NetMeter.exe, затем он вшивается в установщик NetMeterSetup.exe.
#   rustup target add x86_64-pc-windows-gnu && ./build.sh
# Дополнительные флаги cargo можно передать в CARGO_FLAGS.
set -e
cd "$(dirname "$0")"
CARGO=${CARGO:-cargo}
T=x86_64-pc-windows-gnu
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=${CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER:-x86_64-w64-mingw32-gcc}
if [ ! -f payload/PresentMon.exe ]; then
  echo "Положи PresentMon.exe (Intel PresentMon, консольная версия) в папку payload/" >&2
  exit 1
fi
$CARGO build --release $CARGO_FLAGS --target $T --bin NetMeter
# копия с символами остаётся в target/ — по адресу из error.log можно найти строку кода
x86_64-w64-mingw32-strip -o payload/NetMeter.exe target/$T/release/NetMeter.exe
$CARGO build --release $CARGO_FLAGS --target $T --bin NetMeterSetup
mkdir -p dist
cp payload/NetMeter.exe dist/NetMeter.exe
x86_64-w64-mingw32-strip -o dist/NetMeterSetup.exe target/$T/release/NetMeterSetup.exe
# копия установщика с номером версии в имени (для релиза на GitHub)
VER=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2 | sed 's/\.0$//')
rm -f dist/NetMeterSetup-*.exe
cp dist/NetMeterSetup.exe "dist/NetMeterSetup-$VER.exe"
ls -la dist
