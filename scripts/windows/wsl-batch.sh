#!/bin/bash
# usage: wsl-batch.sh <directory with .o files>
# Links every object with the glibc runtime using GNU ld (no gcc needed;
# --eh-frame-hdr is what gcc passes, the unwinder needs it), runs it, and
# writes <name>.out / <name>.exit / <name>.err next to the object.
# Used by wsl-run-corpus.ps1 from Windows, inside WSL.
cd "$(dirname "$0")" || exit 1
dir=$1
[ -f "$dir/start.o" ] || as wsl-start.s -o "$dir/start.o" || exit 1
for o in "$dir"/*.o; do
  n=$(basename "$o" .o)
  [ "$n" = start ] && continue
  if ! ld --eh-frame-hdr -o "/tmp/frcc_$n" "$dir/start.o" "$o" /lib/x86_64-linux-gnu/libc.so.6 /lib/x86_64-linux-gnu/libm.so.6 -dynamic-linker /lib64/ld-linux-x86-64.so.2 2> "$dir/$n.linkerr"; then
    echo "LINKFAIL" > "$dir/$n.exit"
    continue
  fi
  timeout 60 "/tmp/frcc_$n" > "$dir/$n.out" 2> "$dir/$n.err" < /dev/null
  echo $? > "$dir/$n.exit"
  rm -f "/tmp/frcc_$n"
done
