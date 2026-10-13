// Kumquat test program helpers (MIT). Results are printed to stdout (sceIoWrite on fd 1, through
// newlib's printf), one line per check ("ok - name" / "FAIL - name: detail"), then a summary line
// the harness matches: "<suite>: N/M passed".
#pragma once
#include <stdint.h>

extern int kq_passed, kq_failed;

void kq_check(int cond, const char *name, const char *detail, uint32_t got, uint32_t want);
// Each operand is evaluated once (checks call stateful kernel functions).
#define CHECK_EQ(name, got, want)                                  \
	do {                                                           \
		uint32_t got_ = (uint32_t)(got), want_ = (uint32_t)(want); \
		kq_check(got_ == want_, name, #got, got_, want_);          \
	} while (0)
#define CHECK(name, cond)                 \
	do {                                  \
		uint32_t c_ = (cond) != 0;        \
		kq_check(c_, name, #cond, c_, 1); \
	} while (0)

// Prints the summary line.
void kq_done(const char *suite);
