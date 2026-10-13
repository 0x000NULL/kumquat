// bench (MIT): a CPU-bound workload for the speed table (PROGRESS "Speed"). Integer mixing over
// a 64 KB buffer, a branchy byte scan and a float loop, with no kernel calls inside the timed
// part, so the number is the interpreter's own speed. It runs the same work every time and
// prints a checksum (checked against the host-computed value in kumquat-test's bench test).
#include <pspkernel.h>
#include <stdint.h>
#include <stdio.h>

PSP_MODULE_INFO("kq_bench", 0, 1, 0);
PSP_MAIN_THREAD_ATTR(THREAD_ATTR_USER);

#define N 16384
static uint32_t buf[N];

int main(void) {
	uint32_t h = 0x811C9DC5;
	for (int i = 0; i < N; i++) buf[i] = i * 2654435761u;
	for (int round = 0; round < 64; round++) {
		for (int i = 0; i < N; i++) {
			uint32_t v = buf[i] * 1664525u + 1013904223u;
			v ^= h >> 7;
			buf[i] = v;
			h = (h ^ v) * 16777619u;
		}
		const uint8_t *b = (const uint8_t *)buf;
		uint32_t n = 0;
		for (int i = 0; i < N * 4; i++)
			if (b[i] > 0x80) n++;
		h += n;
	}
	float f = 0.0f;
	for (int i = 1; i < 200000; i++) f += 1.0f / (float)i;
	uint32_t fb;
	__builtin_memcpy(&fb, &f, 4);
	printf("bench: checksum %08lx %08lx\n", (unsigned long)h, (unsigned long)fb);
	sceKernelExitGame();
	return 0;
}
