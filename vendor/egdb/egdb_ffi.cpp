#include <cstdio>
#include <mutex>
#include "egdb.h"
#include "egdb_internal.h"
#include "bicoef.h"
#include "bitcount.h"
#include "reverse.h"

static void egdb_msg_stderr(const char* msg) {
    if (msg) {
        std::fprintf(stderr, "info string egdb: %s", msg);
    }
}

extern "C" {

void* egdb_cake_open_ffi(int pieces, int cache_mb, const char* directory) {
    static std::once_flag init_flag;
    std::call_once(init_flag, []() {
        initbicoef();
        init_reverse();
        init_bitcount();
    });
    return static_cast<void*>(
        cake_wld::egdb_open(EGDB_NORMAL, pieces, cache_mb, directory, egdb_msg_stderr)
    );
}

int egdb_cake_lookup_ffi(
    void* handle_ptr,
    unsigned int black,
    unsigned int white,
    unsigned int king,
    int color,
    int cl
) {
    if (!handle_ptr) return EGDB_UNKNOWN;
    auto* handle = static_cast<EGDB_DRIVER*>(handle_ptr);
    EGDB_BITBOARD pos;
    pos.normal.black = black;
    pos.normal.white = white;
    pos.normal.king = king;
    return handle->lookup(handle, &pos, color, cl);
}

void egdb_cake_close_ffi(void* handle_ptr) {
    if (!handle_ptr) return;
    auto* handle = static_cast<EGDB_DRIVER*>(handle_ptr);
    handle->close(handle);
}

} // extern "C"
