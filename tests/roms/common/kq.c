// Kumquat test program helpers (MIT).
#include <stdio.h>
#include "kq.h"

int kq_passed, kq_failed;

void kq_check(int cond, const char *name, const char *detail, uint32_t got, uint32_t want) {
	if (cond) {
		kq_passed++;
		printf("ok - %s\n", name);
	} else {
		kq_failed++;
		printf("FAIL - %s: %s = %08lx, want %08lx\n", name, detail, (unsigned long)got, (unsigned long)want);
	}
}

void kq_done(const char *suite) {
	printf("%s: %d/%d passed\n", suite, kq_passed, kq_passed + kq_failed);
	fflush(stdout);
}
