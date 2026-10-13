// cpu (MIT): the Allegrex's integer instructions. Every expected value comes from the MIPS32
// manual's definition of the instruction (or the public Allegrex documentation for the extras),
// worked by hand; nothing here was recorded from an emulator. Behaviour the manuals leave
// UNPREDICTABLE (division overflow, INS with msb < pos) is not tested.
#include <pspkernel.h>
#include <stdint.h>
#include "kq.h"

PSP_MODULE_INFO("kq_cpu", 0, 1, 0);
PSP_MAIN_THREAD_ATTR(THREAD_ATTR_USER);

// Inputs through volatile so the compiler cannot fold the instructions away.
static volatile uint32_t v_a = 0x12345678, v_b = 0x80000000, v_m1 = 0xFFFFFFFF, v_one = 1, v_zero = 0;

#define R1(insn, x)                                       \
	({                                                    \
		uint32_t r_, x_ = (x);                            \
		__asm__ volatile(insn " %0, %1" : "=r"(r_) : "r"(x_)); \
		r_;                                               \
	})
#define R2(insn, x, y)                                                    \
	({                                                                    \
		uint32_t r_, x_ = (x), y_ = (y);                                  \
		__asm__ volatile(insn " %0, %1, %2" : "=r"(r_) : "r"(x_), "r"(y_)); \
		r_;                                                               \
	})

static uint64_t hilo_op(int op, uint32_t hi, uint32_t lo, uint32_t s, uint32_t t) {
	uint32_t h, l;
	__asm__ volatile("mthi %0\n\tmtlo %1" ::"r"(hi), "r"(lo));
	switch (op) {
	case 0: __asm__ volatile("madd %0, %1" ::"r"(s), "r"(t)); break;
	case 1: __asm__ volatile("maddu %0, %1" ::"r"(s), "r"(t)); break;
	case 2: __asm__ volatile("msub %0, %1" ::"r"(s), "r"(t)); break;
	case 3: __asm__ volatile("msubu %0, %1" ::"r"(s), "r"(t)); break;
	case 4: __asm__ volatile("mult %0, %1" ::"r"(s), "r"(t)); break;
	case 5: __asm__ volatile("multu %0, %1" ::"r"(s), "r"(t)); break;
	case 6: __asm__ volatile("div $zero, %0, %1" ::"r"(s), "r"(t)); break;
	case 7: __asm__ volatile("divu $zero, %0, %1" ::"r"(s), "r"(t)); break;
	}
	__asm__ volatile("mfhi %0\n\tmflo %1" : "=r"(h), "=r"(l));
	return (uint64_t)h << 32 | l;
}

uint32_t br_beq_taken(void);
uint32_t br_bne_not_taken(void);
uint32_t br_beql_not_taken(void);
uint32_t br_bnel_taken(void);
uint32_t br_likely_family(void);
uint32_t br_bltzall_link(void);
uint32_t br_bgezal_link(void);
uint32_t br_jalr_rd(void);
uint32_t ld_no_delay(volatile uint32_t *p);
uint32_t llsc(volatile uint32_t *p);

static void alu(void) {
	CHECK_EQ("addu wraps", v_m1 + v_one, 0);
	CHECK_EQ("subu wraps", v_zero - v_one, 0xFFFFFFFF);
	CHECK_EQ("slt signed", R2("slt", v_m1, v_one), 1);
	CHECK_EQ("sltu unsigned", R2("sltu", v_m1, v_one), 0);
	CHECK_EQ("nor", R2("nor", v_a, v_zero), 0xEDCBA987);
	CHECK_EQ("max signed", R2("max", v_m1, v_one), 1);
	CHECK_EQ("min signed", R2("min", v_m1, v_one), 0xFFFFFFFF);
	CHECK_EQ("max equal", R2("max", v_b, v_b), 0x80000000);
	CHECK_EQ("min INT_MIN", R2("min", v_b, v_zero), 0x80000000);
}

static void shifts(void) {
	uint32_t r;
	__asm__ volatile("sll %0, %1, 31" : "=r"(r) : "r"(v_one));
	CHECK_EQ("sll 31", r, 0x80000000);
	__asm__ volatile("sra %0, %1, 31" : "=r"(r) : "r"(v_b));
	CHECK_EQ("sra 31", r, 0xFFFFFFFF);
	__asm__ volatile("srl %0, %1, 31" : "=r"(r) : "r"(v_b));
	CHECK_EQ("srl 31", r, 1);
	CHECK_EQ("sllv uses 5 bits", R2("sllv", v_one, 33), 2);
	__asm__ volatile("rotr %0, %1, 4" : "=r"(r) : "r"(v_a));
	CHECK_EQ("rotr 4", r, 0x81234567);
	__asm__ volatile("rotr %0, %1, 0" : "=r"(r) : "r"(v_a));
	CHECK_EQ("rotr 0", r, 0x12345678);
	CHECK_EQ("rotrv 36 = 4", R2("rotrv", v_a, 36), 0x81234567);
}

static void bits(void) {
	CHECK_EQ("clz 0", R1("clz", v_zero), 32);
	CHECK_EQ("clz 1", R1("clz", v_one), 31);
	CHECK_EQ("clz msb", R1("clz", v_b), 0);
	CHECK_EQ("clo all ones", R1("clo", v_m1), 32);
	CHECK_EQ("clo F0000000", R1("clo", 0xF0000000 | v_zero), 4);
	CHECK_EQ("clo 0", R1("clo", v_zero), 0);
	CHECK_EQ("seb negative", R1("seb", 0x80 | v_zero), 0xFFFFFF80);
	CHECK_EQ("seb positive", R1("seb", 0x17F | v_zero), 0x7F);
	CHECK_EQ("seh negative", R1("seh", 0x18000 | v_zero), 0xFFFF8000);
	CHECK_EQ("wsbh", R1("wsbh", 0x11223344 | v_zero), 0x22114433);
	CHECK_EQ("wsbw", R1("wsbw", 0x11223344 | v_zero), 0x44332211);
	CHECK_EQ("bitrev 1", R1("bitrev", v_one), 0x80000000);
	CHECK_EQ("bitrev 12345678", R1("bitrev", v_a), 0x1E6A2C48);
	uint32_t r;
	__asm__ volatile("ext %0, %1, 4, 8" : "=r"(r) : "r"(v_a));
	CHECK_EQ("ext pos 4 size 8", r, 0x67);
	__asm__ volatile("ext %0, %1, 0, 32" : "=r"(r) : "r"(v_a));
	CHECK_EQ("ext whole word", r, 0x12345678);
	__asm__ volatile("ext %0, %1, 31, 1" : "=r"(r) : "r"(v_b));
	CHECK_EQ("ext top bit", r, 1);
	r = v_m1;
	__asm__ volatile("ins %0, %1, 8, 8" : "+r"(r) : "r"(v_zero));
	CHECK_EQ("ins clears a byte", r, 0xFFFF00FF);
	r = v_zero;
	__asm__ volatile("ins %0, %1, 16, 16" : "+r"(r) : "r"(0xABCD | v_zero));
	CHECK_EQ("ins high half", r, 0xABCD0000);
	r = v_zero;
	__asm__ volatile("ins %0, %1, 0, 32" : "+r"(r) : "r"(v_a));
	CHECK_EQ("ins whole word", r, 0x12345678);
	r = 7;
	__asm__ volatile("movz %0, %1, %2" : "+r"(r) : "r"(v_a), "r"(v_zero));
	CHECK_EQ("movz moves on zero", r, 0x12345678);
	r = 7;
	__asm__ volatile("movz %0, %1, %2" : "+r"(r) : "r"(v_a), "r"(v_one));
	CHECK_EQ("movz keeps on nonzero", r, 7);
	r = 7;
	__asm__ volatile("movn %0, %1, %2" : "+r"(r) : "r"(v_a), "r"(v_one));
	CHECK_EQ("movn moves on nonzero", r, 0x12345678);
}

static void muldiv(void) {
	CHECK_EQ("mult hi", hilo_op(4, 0, 0, v_b, 2) >> 32, 0xFFFFFFFF);
	CHECK_EQ("mult lo", (uint32_t)hilo_op(4, 0, 0, v_b, 2), 0);
	CHECK_EQ("multu hi", hilo_op(5, 0, 0, v_b, 2) >> 32, 1);
	CHECK_EQ("div quotient", (uint32_t)hilo_op(6, 0, 0, (uint32_t)-7, 2), (uint32_t)-3);
	CHECK_EQ("div remainder", hilo_op(6, 0, 0, (uint32_t)-7, 2) >> 32, (uint32_t)-1);
	CHECK_EQ("divu", (uint32_t)hilo_op(7, 0, 0, 0xFFFFFFFF, 16), 0x0FFFFFFF);
	CHECK_EQ("divu remainder", hilo_op(7, 0, 0, 0xFFFFFFFF, 16) >> 32, 15);
	CHECK_EQ("madd", (uint32_t)hilo_op(0, 0, 5, 3, 4), 17);
	CHECK_EQ("madd negative", hilo_op(0, 0, 5, (uint32_t)-3, 4) >> 32, 0xFFFFFFFF);
	CHECK_EQ("madd negative lo", (uint32_t)hilo_op(0, 0, 5, (uint32_t)-3, 4), (uint32_t)-7);
	CHECK_EQ("maddu carries", hilo_op(1, 0, 0xFFFFFFFF, 0xFFFFFFFF, 2) >> 32, 2);
	CHECK_EQ("maddu carries lo", (uint32_t)hilo_op(1, 0, 0xFFFFFFFF, 0xFFFFFFFF, 2), 0xFFFFFFFD);
	CHECK_EQ("msub", (uint32_t)hilo_op(2, 0, 20, 3, 4), 8);
	CHECK_EQ("msub borrows", hilo_op(2, 0, 0, 1, 1) >> 32, 0xFFFFFFFF);
	CHECK_EQ("msubu borrows", hilo_op(3, 1, 0, 1, 1) >> 32, 0);
	CHECK_EQ("msubu borrows lo", (uint32_t)hilo_op(3, 1, 0, 1, 1), 0xFFFFFFFF);
}

static void memory(void) {
	static volatile uint8_t buf[16] __attribute__((aligned(4))) = {0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77};
	volatile uint8_t *p = buf;
	uint32_t r = 0;
	__asm__ volatile("lwr %0, 1(%1)\n\tlwl %0, 4(%1)" : "+r"(r) : "r"(p));
	CHECK_EQ("lwr+lwl at +1", r, 0x44332211);
	r = 0xAAAAAAAA;
	__asm__ volatile("lwr %0, 3(%1)" : "+r"(r) : "r"(p));
	CHECK_EQ("lwr at +3 keeps the top", r, 0xAAAAAA33);
	r = 0xAAAAAAAA;
	__asm__ volatile("lwl %0, 1(%1)" : "+r"(r) : "r"(p));
	CHECK_EQ("lwl at +1 keeps the bottom", r, 0x1100AAAA);
	__asm__ volatile("swr %0, 9(%1)\n\tswl %0, 12(%1)" ::"r"(0xAABBCCDD), "r"(p) : "memory");
	CHECK_EQ("swr+swl byte 8 untouched", buf[8], 0);
	CHECK_EQ("swr+swl byte 9", buf[9], 0xDD);
	CHECK_EQ("swr+swl byte 12", buf[12], 0xAA);
	CHECK_EQ("swr+swl byte 13 untouched", buf[13], 0);
	int8_t sb = (int8_t)buf[9];
	CHECK_EQ("lb sign-extends", (uint32_t)(int32_t)sb, 0xFFFFFFDD);
	volatile int16_t *h = (volatile int16_t *)(buf + 10);
	CHECK_EQ("lh sign-extends", (uint32_t)(int32_t)*h, 0xFFFFBBCC);
	volatile uint32_t w = 21;
	CHECK_EQ("no load delay", ld_no_delay(&w), 42);
	volatile uint32_t lw = 0;
	CHECK_EQ("ll/sc succeeds", llsc(&lw), 1);
	CHECK_EQ("sc stored", lw, 0x1234);
}

static void branches(void) {
	CHECK_EQ("beq taken runs its slot", br_beq_taken(), 5);
	CHECK_EQ("bne not taken runs its slot", br_bne_not_taken(), 3);
	CHECK_EQ("beql not taken nullifies", br_beql_not_taken(), 2);
	CHECK_EQ("bnel taken runs its slot", br_bnel_taken(), 1);
	CHECK_EQ("branch-likely family", br_likely_family(), 0xF0);
	CHECK_EQ("bltzall links when not taken", br_bltzall_link(), 0);
	CHECK_EQ("bgezal link", br_bgezal_link(), 0);
	CHECK_EQ("jalr rd", br_jalr_rd(), 0);
}

int main(void) {
	alu();
	shifts();
	bits();
	muldiv();
	memory();
	branches();
	kq_done("cpu");
	sceKernelExitGame();
	return 0;
}
