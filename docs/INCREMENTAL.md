# Incremental compilation (`frcc build --incremental`)

`frcc build --incremental a.c b.c …` takes the object of a translation unit
from a content-addressed cache when nothing it depends on has changed, and
stores the objects it compiles. **The output is the same as without
`--incremental`**: the same object bytes, the same diagnostics (text or
JSON), the same exit status. Only the time differs (and `--stats`, which
says how each unit was obtained).

```
frcc build -c --incremental src/*.c          # use and fill the cache
frcc build -c --incremental --stats a.c      # "object cache : direct|preprocessed|miss|uncacheable"
frcc cache stats                             # size, hits, misses
frcc cache clean [--max-size 500M]           # everything, or least recently used objects
frcc cache verify                            # check every file, remove damaged ones
```

Cache directory: `--cache-dir DIR`, else `$FRCC_CACHE_DIR`, else
`$XDG_CACHE_HOME/frcc`, else `~/.cache/frcc`. Files live in `DIR/v1/`
(the format version; another format never sees them). If the directory
cannot be created, the build prints `warning: … compiling without the
object cache` and proceeds; it never fails because of the cache.

## What a cached object depends on

An object is reused only if **all** of these are equal:

| Input | How it is checked |
|-------|-------------------|
| The compiler | version, size and modification time of the `frcc` executable, and the instruction-set settings Cranelift detects on this CPU (the same compiler generates different code on different machines) |
| Options | optimization level, target, backend, PIC (`--no-pic`, `--shared-pic`), IR verification, `-W`, `-w`, lint settings, `-D`/`-U` in order, `-I` directories in order, the bundled include directory, the host's header directories in order, the path of the source as given (it names the module and appears in diagnostics), how diagnostics are rendered (`--json`, color, `-v`), the set of passes named in `$FRCC_DISABLE_PASSES` (optimizer and native backend; added after milestone 4, when a build with passes left out was found to reuse the objects of a full build) |
| The source | SHA-256 of its bytes |
| Every included header | SHA-256 of its bytes *and* its canonical path (`#pragma once` identifies files by it, so a header turned into a symbolic link to another header changes the result) |
| Every place a header was looked for and **not** found | the path still does not exist (a header created earlier on the search path would shadow the one used) |

Not part of the key: `-j` (the output does not depend on it), `--stats`,
`-q`, the output path, the working directory except through relative
paths in the options.

### Two lookups

1. **Direct** (no compiler phase runs): the *manifest* for (compiler,
   options, source bytes) lists the dependency sets seen before — headers
   with their fingerprints, paths that were missing — and the entry each
   one produced (up to 8 per manifest, newest first). The first set that
   still holds gives the object.
2. **After preprocessing**: when no set holds (a header changed, a new
   header appeared), the unit is preprocessed — that reads the real files
   — and the cache is asked for the **token stream**: kind and text of
   every token. A change that does not reach the compiler proper (a
   comment, white space, an unused macro, a header edited and edited back)
   is a hit here, and the new dependency set is added to the manifest so
   that the next build finds it directly.

Phases after preprocessing see nothing of a token but its kind and its
text; its position only matters for diagnostics. Therefore:

* an object **without diagnostics** is keyed by (compiler, options,
  tokens);
* an object **with diagnostics** (warnings) is keyed by (compiler,
  options, tokens, every source byte and header path), because the text of
  a diagnostic shows line, column and the source line. Moving a warning by
  one column is a miss, and the replayed warnings are exactly the ones a
  fresh compilation prints.

### Never cached

* Units that fail to compile (errors, internal errors): they are compiled
  every time and report their errors every time.
* Units that expand `__DATE__` or `__TIME__` (`uncacheable` in `--stats`).
* Units one of whose files had different content when it was included a
  second time (it was modified during the compilation).
* Compilations that ask for an assembly listing (`emit-asm` does not use
  the cache at all; only `build` does).

## Storage

`frc-incremental` (no dependencies; SHA-256 implemented there and checked
against the NIST vectors):

* `objects/xx/yyyy…` — an entry: the object and what is printed for the
  unit (rendered diagnostics, summary line, driver notes, statistics);
* `manifests/xx/yyyy…` — dependency sets;
* `stats.log` — one line of counters per build (`frcc cache stats` adds
  them up);
* `tmp/` — files being written.

Every file starts with a magic number, the format version and the SHA-256
of its body. A file that is truncated, damaged or of another kind is never
used: the lookup treats it as a miss, removes it and counts it
(`corrupt`); `frcc cache verify` checks every file the same way.

**Concurrency.** Files are written to a unique name in `tmp/` and renamed
into place, so a reader sees no file, the old file or the complete new
file — never a partial one — also when several `frcc` processes (or the
workers of one build) store the same key at the same time. Two processes
adding a dependency set to the same manifest at the same moment can lose
one of the two sets: that costs one recompilation later, never a wrong
result. Counters are appended with one `write` per build.

**Clean.** `frcc cache clean` removes everything. `--max-size N[K|M|G]`
removes the least recently used objects (a hit updates the modification
time) until the objects take at most `N` bytes; manifests and counters
stay (a manifest that points to a removed object is a miss).

## Tests

* `crates/frc-incremental` (unit, 11): SHA-256 (NIST vectors, every
  split and length around the block size), keys separate fields and
  domains, entries round-trip, every damaged byte/truncation is refused
  and the file removed, 4 writers and 4 readers on the same keys never see
  a partial entry, manifest order and limit, counters, LRU clean, verify,
  a cache deleted under a running process.
* `crates/frc-preprocessor` (unit): dependencies record files in order of
  first use with the content used, every path searched before the file
  was found, all candidates of a missing header, `__DATE__`/`__TIME__`.
* `crates/frc-driver/tests/incremental.rs` (the `frcc` binary, 8 tests):
  every step compares the build with the cache against a build without
  it (object bytes, stderr, exit status):
  * cold/warm, comment change (preprocessed hit, then direct), source
    change, source reverted (still cached), nested header change, touched
    header, a header that appears earlier on the search path and shadows
    the old one, a file in a place that is never searched, `-D`, `-O2`,
    `--no-pic`, `-w`, `-j1`/`-j7` (hits), both backends separated; the
    linked program runs;
  * a header replaced by a symbolic link to an identical header;
  * `FRCC_DISABLE_PASSES` (an optimizer pass with both backends, a native
    backend optimization): a miss whose object equals a fresh one, then a
    hit; the same set written differently hits;
  * warnings replayed in text and JSON mode, `-W` never cached, a moved
    warning is a miss, errors are never cached and a fixed unit compiles,
    `__DATE__` is uncacheable;
  * a rebuilt compiler (different executable) does not reuse objects;
  * six processes × three rounds building twelve units into separate
    directories with one shared cache: every object equals the reference,
    `cache verify` finds nothing, no temporary file is left;
  * damaged objects are recompiled and counted, `cache verify` reports and
    removes a truncated file;
  * `cache stats` (hit rate), `clean --max-size` keeps the most recent
    objects, invalid sizes are usage errors, `--cache-dir`, a cache
    directory that cannot be created.
* Mutation checks (by hand): ignoring missing paths, ignoring header
  content or leaving `--no-pic` out of the key each make a test fail.

## Limitations

* **Time of check to time of use**: a header edited between the check of
  a dependency set and the end of the build is not noticed — the same as
  for a build that started just before the edit.
* The modification time of the compiler is part of its identity: copying
  the executable (which changes its time) starts with an empty cache.
* Paths in manifests are stored as the preprocessor opened them; relative
  `-I` directories are resolved against the working directory, so the
  same project built from another directory has other manifests (correct,
  but fewer direct hits).
* `frcc analyze`, `emit-object`, `emit-ir` and `emit-asm` do not use the
  cache.
* There is no size limit applied automatically; run `frcc cache clean
  --max-size …` yourself.
* Objects are not shared between machines (the Cranelift ISA settings and
  the compiler executable are part of the key).
