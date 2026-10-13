// fpu (MIT): COP1, the Allegrex's single-precision FPU. Expected values are IEEE 754 single
// precision results (round to nearest even) and the MIPS32 manual's definitions of the
// conversions, compares and branches. Not tested, and listed in COMPAT as exclusions: FCR0,
// arithmetic under a non-default rounding mode, NaN/overflow conversion results, denormals.
#include <pspkernel.h>
#include <stdint.h>
#include <string.h>
#include "kq.h"

PSP_MODULE_INFO("kq_fpu", 0, 1, 0);
PSP_MAIN_THREAD_ATTR(THREAD_ATTR_USER);

static uint32_t bits(float f) {
	uint32_t u;
	memcpy(&u, &f, 4);
	return u;
}

static float flt(uint32_t u) {
	float f;
	memcpy(&f, &u, 4);
	return f;
}

static volatile float v_1 = 1.0f, v_2 = 2.0f, v_3 = 3.0f, v_0 = 0.0f, v_01 = 0.1f, v_02 = 0.2f, v_15 = 1.5f, v_075 = 0.75f, v_1e30 = 1e30f;

static void set_rm(uint32_t rm) {
	uint32_t f;
	__asm__ volatile("cfc1 %0, $31" : "=r"(f));
	f = (f & ~3u) | rm;
	__asm__ volatile("ctc1 %0, $31" ::"r"(f));
}

static uint32_t get_fcr31(void) {
	uint32_t f;
	__asm__ volatile("cfc1 %0, $31" : "=r"(f));
	return f;
}

#define CONV(insn, x)                                                             \
	({                                                                            \
		float x_ = (x);                                                           \
		uint32_t r_;                                                              \
		__asm__ volatile(insn " $f0, %1\n\tmfc1 %0, $f0" : "=r"(r_) : "f"(x_) : "$f0"); \
		r_;                                                                       \
	})

// c.<cond>.s then bc1t: 1 if the condition held.
#define CMP(cond, x, y)                                                       \
	({                                                                        \
		float x_ = (x), y_ = (y);                                             \
		uint32_t r_;                                                          \
		__asm__ volatile(".set noreorder\n\t"                                 \
						 "c." cond ".s %1, %2\n\t"                            \
						 "nop\n\t"                                            \
						 "li %0, 1\n\t"                                       \
						 "bc1t 1f\n\t"                                        \
						 "nop\n\t"                                            \
						 "li %0, 0\n"                                         \
						 "1:\n\t"                                             \
						 ".set reorder"                                       \
						 : "=&r"(r_)                                          \
						 : "f"(x_), "f"(y_));                                 \
		r_;                                                                   \
	})

static void arith(void) {
	CHECK_EQ("add.s 0.1+0.2", bits(v_01 + v_02), 0x3E99999A);
	CHECK_EQ("sub.s", bits(v_3 - v_075), 0x40100000);
	CHECK_EQ("mul.s", bits(v_15 * v_15), 0x40100000);
	CHECK_EQ("div.s 1/3", bits(v_1 / v_3), 0x3EAAAAAB);
	CHECK_EQ("mul.s overflows to +inf", bits(v_1e30 * v_1e30), 0x7F800000);
	CHECK_EQ("div.s 1/0 = +inf", bits(v_1 / v_0), 0x7F800000);
	CHECK_EQ("div.s -1/0 = -inf", bits(-v_1 / v_0), 0xFF800000);
	float r;
	__asm__ volatile("sqrt.s %0, %1" : "=f"(r) : "f"(v_2));
	CHECK_EQ("sqrt.s 2", bits(r), 0x3FB504F3);
	__asm__ volatile("abs.s %0, %1" : "=f"(r) : "f"(flt(0xBFC00000)));
	CHECK_EQ("abs.s", bits(r), 0x3FC00000);
	__asm__ volatile("neg.s %0, %1" : "=f"(r) : "f"(v_15));
	CHECK_EQ("neg.s", bits(r), 0xBFC00000);
	__asm__ volatile("mov.s %0, %1" : "=f"(r) : "f"(flt(0x7FC00001)));
	CHECK_EQ("mov.s keeps NaN bits", bits(r), 0x7FC00001);
	float z = v_0 / v_0;
	CHECK("0/0 is NaN", CMP("un", z, z));
}

static void conversions(void) {
	CHECK_EQ("round.w.s 2.5", CONV("round.w.s", 2.5f), 2);
	CHECK_EQ("round.w.s 3.5", CONV("round.w.s", 3.5f), 4);
	CHECK_EQ("round.w.s -2.5", CONV("round.w.s", -2.5f), (uint32_t)-2);
	CHECK_EQ("trunc.w.s -2.5", CONV("trunc.w.s", -2.5f), (uint32_t)-2);
	CHECK_EQ("ceil.w.s -2.5", CONV("ceil.w.s", -2.5f), (uint32_t)-2);
	CHECK_EQ("ceil.w.s 2.25", CONV("ceil.w.s", 2.25f), 3);
	CHECK_EQ("floor.w.s -2.5", CONV("floor.w.s", -2.5f), (uint32_t)-3);
	CHECK_EQ("floor.w.s 2.75", CONV("floor.w.s", 2.75f), 2);
	set_rm(0);
	CHECK_EQ("cvt.w.s nearest 1.5", CONV("cvt.w.s", 1.5f), 2);
	CHECK_EQ("cvt.w.s nearest 2.5", CONV("cvt.w.s", 2.5f), 2);
	set_rm(1);
	CHECK_EQ("cvt.w.s toward zero -1.5", CONV("cvt.w.s", -1.5f), (uint32_t)-1);
	set_rm(2);
	CHECK_EQ("cvt.w.s up -1.5", CONV("cvt.w.s", -1.5f), (uint32_t)-1);
	CHECK_EQ("cvt.w.s up 1.25", CONV("cvt.w.s", 1.25f), 2);
	set_rm(3);
	CHECK_EQ("cvt.w.s down -1.5", CONV("cvt.w.s", -1.5f), (uint32_t)-2);
	CHECK_EQ("fcr31 keeps RM", get_fcr31() & 3, 3);
	set_rm(0);
	uint32_t r;
	__asm__ volatile("mtc1 %1, $f0\n\tcvt.s.w $f0, $f0\n\tmfc1 %0, $f0" : "=r"(r) : "r"(16777217) : "$f0");
	CHECK_EQ("cvt.s.w rounds to even", r, 0x4B800000);
	__asm__ volatile("mtc1 %1, $f0\n\tcvt.s.w $f0, $f0\n\tmfc1 %0, $f0" : "=r"(r) : "r"(-3) : "$f0");
	CHECK_EQ("cvt.s.w negative", r, 0xC0400000);
}

static void compares(void) {
	float nan = flt(0x7FC00000);
	CHECK_EQ("c.eq equal", CMP("eq", v_2, v_2), 1);
	CHECK_EQ("c.eq NaN", CMP("eq", nan, nan), 0);
	CHECK_EQ("c.ueq NaN", CMP("ueq", nan, v_1), 1);
	CHECK_EQ("c.un NaN", CMP("un", v_1, nan), 1);
	CHECK_EQ("c.un ordered", CMP("un", v_1, v_2), 0);
	CHECK_EQ("c.olt", CMP("olt", v_1, v_2), 1);
	CHECK_EQ("c.olt NaN", CMP("olt", nan, v_2), 0);
	CHECK_EQ("c.ult NaN", CMP("ult", nan, v_2), 1);
	CHECK_EQ("c.ole equal", CMP("ole", v_2, v_2), 1);
	CHECK_EQ("c.lt", CMP("lt", v_2, v_1), 0);
	CHECK_EQ("c.le", CMP("le", v_1, v_2), 1);
	CHECK_EQ("c.f", CMP("f", v_1, v_1), 0);
	CHECK_EQ("c.seq", CMP("seq", v_1, v_1), 1);
	CHECK_EQ("c.ngt", CMP("ngt", v_1, v_2), 1);
	CHECK_EQ("-0 == +0", CMP("eq", flt(0x80000000), v_0), 1);
	// bc1fl not taken (the condition is true) nullifies its delay slot.
	uint32_t r;
	__asm__ volatile(".set noreorder\n\t"
					 "c.eq.s %1, %1\n\t"
					 "li %0, 0\n\t"
					 "bc1fl 1f\n\t"
					 "ori %0, %0, 1\n\t"
					 "ori %0, %0, 2\n"
					 "1:\n\t"
					 ".set reorder"
					 : "=&r"(r)
					 : "f"(v_1));
	CHECK_EQ("bc1fl not taken nullifies", r, 2);
}

static void moves(void) {
	static volatile uint32_t mem[2] __attribute__((aligned(4))) = {0x40490FDB, 0};
	uint32_t r;
	__asm__ volatile("lwc1 $f2, 0(%1)\n\tswc1 $f2, 4(%1)\n\tmfc1 %0, $f2" : "=r"(r) : "r"(mem) : "$f2", "memory");
	CHECK_EQ("lwc1/mfc1", r, 0x40490FDB);
	CHECK_EQ("swc1", mem[1], 0x40490FDB);
}

int main(void) {
	arith();
	conversions();
	compares();
	moves();
	kq_done("fpu");
	sceKernelExitGame();
	return 0;
}
