#pragma once

#include <algorithm>
#include <cerrno>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <fcntl.h>
#include <iterator>
#include <strings.h>
#include <sys/stat.h>
#include <sys/sysinfo.h>
#include <unistd.h>

#ifndef EGDB_EXPORTS
#define EGDB_EXPORTS
#endif
#define __cdecl
#define __declspec(x)
#define __int64 int64_t
#define INLINE inline
#define MAX_PATH 4096

typedef void* HANDLE;
typedef unsigned long DWORD;
typedef int32_t LONG;
typedef int BOOL;
typedef size_t SIZE_T;
typedef unsigned char BYTE;

#define TRUE 1
#define FALSE 0
#define INVALID_HANDLE_VALUE ((HANDLE)(intptr_t)-1)
#define INVALID_SET_FILE_POINTER ((DWORD)-1)
#define INVALID_FILE_SIZE ((DWORD)-1)

#define GENERIC_READ 0x80000000U
#define FILE_SHARE_READ 0x00000001U
#define OPEN_EXISTING 3
#define FILE_ATTRIBUTE_NORMAL 0x80
#define FILE_ATTRIBUTE_READONLY 0x01
#define FILE_FLAG_NO_BUFFERING 0x20000000U
#define FILE_FLAG_RANDOM_ACCESS 0x10000000U
#define _stricmp strcasecmp

#define FILE_BEGIN SEEK_SET
#define FILE_CURRENT SEEK_CUR
#define FILE_END SEEK_END

#define MEM_COMMIT 0x1000
#define MEM_RESERVE 0x2000
#define MEM_RELEASE 0x8000
#define PAGE_READWRITE 0x04

typedef union _LARGE_INTEGER {
    struct {
        uint32_t LowPart;
        int32_t HighPart;
    };
    int64_t QuadPart;
} LARGE_INTEGER;

typedef struct _MEMORYSTATUS {
    DWORD dwLength;
    DWORD dwMemoryLoad;
    SIZE_T dwTotalPhys;
    SIZE_T dwAvailPhys;
    SIZE_T dwTotalPageFile;
    SIZE_T dwAvailPageFile;
    SIZE_T dwTotalVirtual;
    SIZE_T dwAvailVirtual;
} MEMORYSTATUS;

typedef struct _SYSTEM_INFO {
    DWORD dwPageSize;
    DWORD dwAllocationGranularity;
} SYSTEM_INFO;

static inline void GlobalMemoryStatus(MEMORYSTATUS* lpBuffer) {
    if (!lpBuffer) return;
    std::memset(lpBuffer, 0, sizeof(MEMORYSTATUS));
    lpBuffer->dwLength = sizeof(MEMORYSTATUS);
    struct sysinfo info;
    if (::sysinfo(&info) == 0) {
        lpBuffer->dwTotalPhys = (SIZE_T)info.totalram * info.mem_unit;
        lpBuffer->dwAvailPhys = (SIZE_T)info.freeram * info.mem_unit;
    } else {
        lpBuffer->dwTotalPhys = 8ULL * 1024 * 1024 * 1024;
        lpBuffer->dwAvailPhys = 4ULL * 1024 * 1024 * 1024;
    }
}

static inline void GetSystemInfo(SYSTEM_INFO* lpSystemInfo) {
    if (!lpSystemInfo) return;
    lpSystemInfo->dwPageSize = 4096;
    lpSystemInfo->dwAllocationGranularity = 65536;
}

static inline DWORD GetLastError() {
    return (DWORD)errno;
}

static inline DWORD GetTickCount() {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (DWORD)(ts.tv_sec * 1000ULL + ts.tv_nsec / 1000000ULL);
}

static inline HANDLE CreateFileA(
    const char* lpFileName,
    DWORD /*dwDesiredAccess*/,
    DWORD /*dwShareMode*/,
    void* /*lpSecurityAttributes*/,
    DWORD /*dwCreationDisposition*/,
    DWORD /*dwFlagsAndAttributes*/,
    HANDLE /*hTemplateFile*/
) {
    char buf[MAX_PATH];
    size_t i = 0;
    for (; lpFileName[i] && i + 1 < MAX_PATH; ++i) {
        buf[i] = (lpFileName[i] == '\\') ? '/' : lpFileName[i];
    }
    buf[i] = '\0';
    int fd = ::open(buf, O_RDONLY);
    if (fd < 0) return INVALID_HANDLE_VALUE;
    return (HANDLE)(intptr_t)(fd + 1);
}
#define CreateFile CreateFileA

static inline BOOL CloseHandle(HANDLE hObject) {
    if (hObject == INVALID_HANDLE_VALUE || hObject == nullptr) return FALSE;
    int fd = (int)(intptr_t)hObject - 1;
    return (::close(fd) == 0) ? TRUE : FALSE;
}

static inline BOOL ReadFile(
    HANDLE hFile,
    void* lpBuffer,
    DWORD nNumberOfBytesToRead,
    DWORD* lpNumberOfBytesRead,
    void* /*lpOverlapped*/
) {
    if (hFile == INVALID_HANDLE_VALUE || hFile == nullptr) return FALSE;
    int fd = (int)(intptr_t)hFile - 1;
    size_t total = 0;
    char* dst = static_cast<char*>(lpBuffer);
    while (total < nNumberOfBytesToRead) {
        ssize_t r = ::read(fd, dst + total, nNumberOfBytesToRead - total);
        if (r < 0) return FALSE;
        if (r == 0) break;
        total += (size_t)r;
    }
    if (lpNumberOfBytesRead) *lpNumberOfBytesRead = (DWORD)total;
    return TRUE;
}

static inline DWORD SetFilePointer(
    HANDLE hFile,
    LONG lDistanceToMove,
    LONG* lpDistanceToMoveHigh,
    DWORD dwMoveMethod
) {
    if (hFile == INVALID_HANDLE_VALUE || hFile == nullptr) return INVALID_SET_FILE_POINTER;
    int fd = (int)(intptr_t)hFile - 1;
    int64_t dist = lDistanceToMove;
    if (lpDistanceToMoveHigh) {
        dist = ((int64_t)(*lpDistanceToMoveHigh) << 32) | (uint32_t)lDistanceToMove;
    }
    off_t res = ::lseek(fd, (off_t)dist, (int)dwMoveMethod);
    if (res == (off_t)-1) return INVALID_SET_FILE_POINTER;
    if (lpDistanceToMoveHigh) *lpDistanceToMoveHigh = (LONG)(res >> 32);
    return (DWORD)(res & 0xFFFFFFFFULL);
}

static inline BOOL SetFilePointerEx(
    HANDLE hFile,
    LARGE_INTEGER liDistanceToMove,
    LARGE_INTEGER* lpNewFilePointer,
    DWORD dwMoveMethod
) {
    if (hFile == INVALID_HANDLE_VALUE || hFile == nullptr) return FALSE;
    int fd = (int)(intptr_t)hFile - 1;
    off_t res = ::lseek(fd, (off_t)liDistanceToMove.QuadPart, (int)dwMoveMethod);
    if (res == (off_t)-1) return FALSE;
    if (lpNewFilePointer) lpNewFilePointer->QuadPart = (int64_t)res;
    return TRUE;
}

static inline DWORD GetFileSize(HANDLE hFile, DWORD* lpFileSizeHigh) {
    if (hFile == INVALID_HANDLE_VALUE || hFile == nullptr) return INVALID_FILE_SIZE;
    int fd = (int)(intptr_t)hFile - 1;
    struct stat st;
    if (::fstat(fd, &st) != 0) return INVALID_FILE_SIZE;
    if (lpFileSizeHigh) *lpFileSizeHigh = (DWORD)((uint64_t)st.st_size >> 32);
    return (DWORD)((uint64_t)st.st_size & 0xFFFFFFFFULL);
}

static inline BOOL GetFileSizeEx(HANDLE hFile, LARGE_INTEGER* lpFileSize) {
    if (hFile == INVALID_HANDLE_VALUE || hFile == nullptr) return FALSE;
    int fd = (int)(intptr_t)hFile - 1;
    struct stat st;
    if (::fstat(fd, &st) != 0) return FALSE;
    if (lpFileSize) lpFileSize->QuadPart = (int64_t)st.st_size;
    return TRUE;
}

static inline void* VirtualAlloc(void* /*lpAddress*/, SIZE_T dwSize, DWORD /*flAllocationType*/, DWORD /*flProtect*/) {
    size_t aligned = (dwSize + 4095) & ~(size_t)4095;
    if (aligned == 0) aligned = 4096;
    void* p = nullptr;
    if (::posix_memalign(&p, 4096, aligned) != 0) return nullptr;
    std::memset(p, 0, aligned);
    return p;
}

static inline BOOL VirtualFree(void* lpAddress, SIZE_T /*dwSize*/, DWORD /*dwFreeType*/) {
    ::free(lpAddress);
    return TRUE;
}

static inline void* _aligned_malloc(size_t size, size_t alignment) {
    if (alignment < sizeof(void*)) alignment = sizeof(void*);
    void* p = nullptr;
    if (::posix_memalign(&p, alignment, size ? size : alignment) != 0) return nullptr;
    return p;
}

static inline void _aligned_free(void* memblock) {
    ::free(memblock);
}
