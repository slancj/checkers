# Porting `egdb_8x8` (Cake 6-Piece Endgame Database) to Linux & Rust

This document summarizes how Ed Gilbert's MIT/Boost-licensed [`egdb_8x8`](https://github.com/eygilbert/egdb_8x8) C++ driver and Martin Fierz's 6-piece Cake endgame database (`db5`/`db6`) were ported to Linux and integrated into the Rust engine alongside our Pure-Rust tablebase ([src/tb.rs](src/tb.rs)).

---

## 1. Obtaining the 6-Piece Database Files
- Downloaded the 5- and 6-piece Cake WLD database archive from `https://www.fierz.ch/db6.zip` (`21.8 MB` zip, extracting to `40 MB`: `db5.cpr`, `db5.idx`, `db6.cpr`, `db6.idx`) into `~/checkers/egdb_data/` on `scrawnyboi`.
- Added `/egdb_data` to [.gitignore](.gitignore) and `--exclude 'egdb_data/'` to [tools/deploy_scrawnyboi.sh](tools/deploy_scrawnyboi.sh) so `rsync --delete` preserves the database files on `scrawnyboi`.

---

## 2. Extracting the Minimal C++ Driver (`vendor/egdb/`)
Instead of pulling the entire 40+ file Windows solution (KingsRow v1/v2/v3, Chinook, DTW, MTC, etc.), only the files required by the Cake WLD driver (`cake_wld`) were vendored into [vendor/egdb/](vendor/egdb/):
- **Core driver:** `egdb.h`, `egdb_internal.h`, `egdb_common.h`, `egdb_common.cpp`, `egdb_cake.cpp`, `crc.h`, `crc.cpp`
- **Bitboard & indexing helpers:** `board.h`, `bool.h`, `project.h`, `bicoef.h`, `bicoef.cpp` (from `builddb/bicoef.c`), `bitcount.h`, `bitcount.cpp`, `bitboard_convert.h`, `bitboard_convert.cpp`, `indexing.h`, `indexing.cpp`, `pext.h`, `pext.cpp`, `instruction_set.h`, `instruction_set.cpp`, `reverse.h`, `reverse.cpp`
- **RLE compression tables:** `rle_tables.h`, `rle_tables.cpp`
- **License:** `LICENSE_1_0.txt` (Boost Software License 1.0)
- Converted CRLF (`\r\n`) line endings to LF.

---

## 3. Porting Windows/MSVC Code to Linux `g++`

### A. Win32 Shim Headers (`vendor/egdb/linux_shim/`)
Created two lightweight shim headers injected via `-include vendor/egdb/linux_shim/windows.h`:
- **[vendor/egdb/linux_shim/windows.h](vendor/egdb/linux_shim/windows.h):**
  - Replaced Win32 file I/O (`CreateFileA`, `ReadFile`, `CloseHandle`, `SetFilePointer`, `SetFilePointerEx`, `GetFileSize`, `GetFileSizeEx`) with POSIX `open`, `read`, `close`, `lseek`, and `fstat` (mapping `fd` to `HANDLE` as `(HANDLE)(intptr_t)(fd + 1)` so `0` is never confused with `NULL`).
  - Replaced `VirtualAlloc`/`VirtualFree` and `_aligned_malloc`/`_aligned_free` with `posix_memalign`/`free`.
  - Stubbed `GlobalMemoryStatus` (via `<sys/sysinfo.h>`), `GetSystemInfo`, `GetLastError` (`errno`), `GetTickCount` (`clock_gettime`), `_stricmp` (`strcasecmp`), and MSVC keywords (`__cdecl`, `__declspec`, `__int64`, `INLINE`).
  - Added `#include <algorithm>` and `#include <iterator>` for `std::begin` / `std::end` in `rle_tables.h`.
- **[vendor/egdb/linux_shim/intrin.h](vendor/egdb/linux_shim/intrin.h):**
  - Implemented `_InterlockedExchange` (`__atomic_exchange_n`), `_mm_pause` (`__builtin_ia32_pause`), `_BitScanForward` (`__builtin_ctzl`), `_BitScanReverse` (`__builtin_clzl`), `__popcnt` (`__builtin_popcount`), `_pext_u32` / `_pdep_u32` (BMI2 builtins with portable scalar fallback), and `__cpuid` / `__cpuidex` (inline `cpuid` asm).

### B. Minimal Source Fixes
1. **`egdb.h`:** Removed duplicate `extern` in `EGDB_API unsigned int egdb_version;` (`extern "C" extern ...` is rejected by `g++`).
2. **`board.h`:** Replaced the two anonymous structs in `BOARD` that both declared `BITBOARD king;` (an MSVC extension rejected by `g++`) with a single `struct` containing an inner `union { BITBOARD pieces[2]; struct { BITBOARD black; BITBOARD white; }; }; BITBOARD king;`.
3. **`egdb_cake.cpp`:**
   - Changed trailing `\` path separator to `/` (`initdblookup`) so both `CreateFile` and `fopen` open `egdb_data/db5.idx` etc. cleanly on Linux.
   - Updated `build_file_table` to probe `access(probe_path, F_OK) == 0` before registering `db<N>.cpr`, allowing `db5.cpr` + `db6.cpr` to load without requiring `db2.cpr`/`db3.cpr`/`db4.cpr` (since 2–5 pieces are already covered by [src/tb.rs](src/tb.rs)).

---

## 4. C-ABI Bridge, `build.rs`, & Rust Wrapper

- **[vendor/egdb/egdb_ffi.cpp](vendor/egdb/egdb_ffi.cpp):**
  - Exposed three `extern "C"` functions: `egdb_cake_open_ffi`, `egdb_cake_lookup_ffi`, and `egdb_cake_close_ffi`.
  - **Critical fix:** Added `std::call_once` inside `egdb_cake_open_ffi` to invoke `initbicoef()`, `init_reverse()`, and `init_bitcount()`. On Windows these ran in `DllMain`; without `init_bitcount()`, `bitcount_table` stayed all-zeros and `egdb_cake` treated every position as 0 pieces.
- **[build.rs](build.rs):**
  - Compiles the 11 `.cpp` files in `vendor/egdb/` with `g++ -O3 -std=c++17 -fpermissive -fPIC` into `libegdb.a` via `ar rcs` and links `static=egdb` + `stdc++` (zero extra Cargo dependencies).
- **[src/egdb.rs](src/egdb.rs):**
  - Safe `Egdb` wrapper (`Send + Sync`, `Drop` closes handle) mapping our 35-bit ghost-bit `Board` to `EGDB_NORMAL_BITBOARD` via `mask35_to_mask32`.
  - Resolves mandatory captures recursively in `probe_wdl` and guards `probe_quiet_wdl` against opponent-capture (`has_opp_captures`) positions, as required by `egdb_8x8` (Cake WLD databases do not store valid values when either side has a pending capture).
- **[src/search.rs](src/search.rs):**
  - `Engine::new` loads **both** `./tb` (`src/tb.rs`, 2–5p WDL + DTC) and `./egdb_data` (`src/egdb.rs`, 2–6p Cake WLD with 64 MB cache).
  - Probes `tb` first for 2–5 pieces (including instant all-king DTC conversions) and falls back to `egdb` for 6-piece positions (or 2–6 pieces if `./tb` is absent).

---

## 5. Verification
- Local & remote `cargo test`: **20/20** unit tests pass.
- Cross-verification on `scrawnyboi`: **500/500** random quiet 5-piece positions matched **100%** between `src/tb.rs` and `src/egdb.rs` (`Cake db5`).
