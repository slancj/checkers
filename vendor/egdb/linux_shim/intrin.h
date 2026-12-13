#pragma once

#include <cstdint>

static inline long _InterlockedExchange(volatile long* target, long value) {
    return __atomic_exchange_n(target, value, __ATOMIC_SEQ_CST);
}

static inline void _mm_pause() {
#if defined(__x86_64__) || defined(__i386__)
    __builtin_ia32_pause();
#endif
}

static inline unsigned char _BitScanForward(unsigned long* index, unsigned long mask) {
    if (mask == 0) return 0;
    *index = (unsigned long)__builtin_ctzl(mask);
    return 1;
}

static inline unsigned char _BitScanReverse(unsigned long* index, unsigned long mask) {
    if (mask == 0) return 0;
    *index = (unsigned long)(sizeof(unsigned long) * 8 - 1 - __builtin_clzl(mask));
    return 1;
}

static inline unsigned int __popcnt(unsigned int x) {
    return (unsigned int)__builtin_popcount(x);
}

static inline uint32_t _pext_u32(uint32_t val, uint32_t mask) {
#if defined(__BMI2__)
    return __builtin_ia32_pext_si(val, mask);
#else
    uint32_t res = 0;
    uint32_t bb = 1;
    while (mask) {
        if (val & mask & -mask) res |= bb;
        mask &= mask - 1;
        bb <<= 1;
    }
    return res;
#endif
}

static inline uint32_t _pdep_u32(uint32_t val, uint32_t mask) {
#if defined(__BMI2__)
    return __builtin_ia32_pdep_si(val, mask);
#else
    uint32_t res = 0;
    uint32_t bb = 1;
    while (mask) {
        if (val & bb) res |= mask & -mask;
        mask &= mask - 1;
        bb <<= 1;
    }
    return res;
#endif
}

static inline void __cpuid(int info[4], int function_id) {
#if defined(__x86_64__) || defined(__i386__)
    __asm__ __volatile__(
        "cpuid"
        : "=a"(info[0]), "=b"(info[1]), "=c"(info[2]), "=d"(info[3])
        : "a"(function_id), "c"(0)
    );
#else
    info[0] = info[1] = info[2] = info[3] = 0;
#endif
}

static inline void __cpuidex(int info[4], int function_id, int subfunction_id) {
#if defined(__x86_64__) || defined(__i386__)
    __asm__ __volatile__(
        "cpuid"
        : "=a"(info[0]), "=b"(info[1]), "=c"(info[2]), "=d"(info[3])
        : "a"(function_id), "c"(subfunction_id)
    );
#else
    info[0] = info[1] = info[2] = info[3] = 0;
#endif
}
