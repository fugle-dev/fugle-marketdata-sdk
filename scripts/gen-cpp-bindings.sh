#!/usr/bin/env bash
# Generate the C++ UniFFI bindings from a built library, and patch them.
#
#   scripts/gen-cpp-bindings.sh LIBRARY [DIR]   # DIR defaults to bindings/cpp
#
# LIBRARY is marketdata-uniffi built with the `cpp` feature. The Makefile's
# `gen-cpp`, ci.yml and build-uniffi.yml all generate through this script.
#
# uniffi-bindgen-cpp reads the interface from the library's symbol table. When
# it finds none it writes nothing and still exits 0. That is so for a Linux
# library from `cargo zigbuild --release`: zig drops .symtab, and the symbols
# left in .dynsym are not read. build-uniffi.yml generated from such a library
# and shipped the files of the checkout instead (#442). So the output goes to
# an empty directory first, and DIR only changes once every file is there.
set -euo pipefail

if [ $# -lt 1 ] || [ $# -gt 2 ]; then
  echo "usage: $0 LIBRARY [DIR]" >&2
  exit 2
fi
lib=$1
out=${2:-bindings/cpp}
scripts=$(cd "$(dirname "$0")" && pwd)

[ -f "$lib" ] || { echo "gen-cpp-bindings: no such library: $lib" >&2; exit 1; }

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

uniffi-bindgen-cpp --library "$lib" -o "$tmp"
for file in marketdata_uniffi.hpp marketdata_uniffi.cpp marketdata_uniffi_scaffolding.hpp; do
  if [ ! -s "$tmp/$file" ]; then
    echo "gen-cpp-bindings: uniffi-bindgen-cpp did not write $file; does $lib have a symbol table (.symtab)?" >&2
    exit 1
  fi
done
python3 "$scripts/patch-cpp-bindings.py" "$tmp"

mkdir -p "$out"
rm -f "$out"/*.hpp "$out"/*.cpp
cp "$tmp"/* "$out/"
