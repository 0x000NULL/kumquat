// vfpu (MIT): the VFPU (COP2). Each check runs a few VFPU instructions on fixed inputs and
// compares the result with a value that holds on hardware:
// - integer-valued data, so sums, products and the conversions are exact, and the expected
//   values are computed on the FPU (checked by the fpu program);
// - the matrix orientations from the pspsdk's libgum (BSD), which games run on hardware:
//   gumMultMatrix's `vmmul.q M200, M000, M100` is a x b with the matrices loaded column by
//   column, and gumFastInverse's `vtfm3.t C030, M200, C100` is the transpose of M200 times C100;
// - the transcendentals (whose approximations are undocumented) to within 2^-16, relative.
// Not tested (COMPAT exclusions): vrnd* values, NaN and infinity cases, denormals.
#include <pspkernel.h>
#include <stdint.h>
#include <string.h>
#include "kq.h"

PSP_MODULE_INFO("kq_vfpu", 0, 1, 0);
PSP_MAIN_THREAD_ATTR(THREAD_ATTR_USER | THREAD_ATTR_VFPU);

static float __attribute__((aligned(16))) A[16], B[16], R[16], W[16];

static uint32_t bits(float f) {
	uint32_t u;
	memcpy(&u, &f, 4);
	return u;
}

static void set4(float *p, float a, float b, float c, float d) {
	p[0] = a, p[1] = b, p[2] = c, p[3] = d;
}

// Checks R[0..n] against W[0..n], bit for bit.
static void check_exact(const char *name, int n) {
	int i, ok = 1, bad = 0;
	for (i = 0; i < n; i++)
		if (bits(R[i]) != bits(W[i])) {
			ok = 0;
			bad = i;
			break;
		}
	kq_check(ok, name, "R[i]", bits(R[bad]), bits(W[bad]));
}

// Checks R[0] against `want` to within 2^-16 relative (or absolute below 1).
static void check_near(const char *name, float want) {
	float d = R[0] - want, m = want < 0 ? -want : want;
	if (d < 0)
		d = -d;
	if (m < 1)
		m = 1;
	kq_check(d <= m / 65536.0f, name, "R[0]", bits(R[0]), bits(want));
}

// Runs `insns` with A in M000 (loaded column by column), B in M100, and C200 cleared, then
// stores M200 to R. %0 = A, %1 = B, %2 = R.
#define VRUN(insns)                                                                           \
	__asm__ volatile("lv.q C000, 0(%0)\n lv.q C010, 16(%0)\n lv.q C020, 32(%0)\n lv.q C030, 48(%0)\n" \
	                 "lv.q C100, 0(%1)\n lv.q C110, 16(%1)\n lv.q C120, 32(%1)\n lv.q C130, 48(%1)\n" \
	                 "vmzero.q M200\n" insns "\n"                                            \
	                 "sv.q C200, 0(%2)\n sv.q C210, 16(%2)\n sv.q C220, 32(%2)\n sv.q C230, 48(%2)\n" \
	                 :                                                                        \
	                 : "r"(A), "r"(B), "r"(R)                                                 \
	                 : "memory")

static void arithmetic(void) {
	int i;
	set4(A, 1, -2, 3.5f, 100);
	set4(B, 4, 0.5f, -8, 2);
	VRUN("vadd.q C200, C000, C100");
	for (i = 0; i < 4; i++)
		W[i] = A[i] + B[i];
	check_exact("vadd.q", 4);
	VRUN("vsub.q C200, C000, C100");
	for (i = 0; i < 4; i++)
		W[i] = A[i] - B[i];
	check_exact("vsub.q", 4);
	VRUN("vmul.q C200, C000, C100");
	for (i = 0; i < 4; i++)
		W[i] = A[i] * B[i];
	check_exact("vmul.q", 4);
	VRUN("vdiv.q C200, C000, C100");
	for (i = 0; i < 4; i++)
		W[i] = A[i] / B[i];
	check_exact("vdiv.q", 4);
	// vscl: times the scalar S100 (B[0] = 4).
	VRUN("vscl.q C200, C000, S100");
	for (i = 0; i < 4; i++)
		W[i] = A[i] * 4;
	check_exact("vscl.q", 4);
	VRUN("vmin.q C200, C000, C100");
	for (i = 0; i < 4; i++)
		W[i] = A[i] < B[i] ? A[i] : B[i];
	check_exact("vmin.q", 4);
	VRUN("vmax.q C200, C000, C100");
	for (i = 0; i < 4; i++)
		W[i] = A[i] > B[i] ? A[i] : B[i];
	check_exact("vmax.q", 4);
	VRUN("vdot.q S200, C000, C100");
	W[0] = 1 * 4 + -2 * 0.5f + 3.5f * -8 + 100 * 2;
	check_exact("vdot.q", 1);
	// vhdp: the dot product with the last element of the first vector taken as 1.
	VRUN("vhdp.q S200, C000, C100");
	W[0] = 1 * 4 + -2 * 0.5f + 3.5f * -8 + 2;
	check_exact("vhdp.q", 1);
	// vfad: the sum of the elements; vavg: their mean.
	VRUN("vfad.q S200, C000");
	W[0] = 1 - 2 + 3.5f + 100;
	check_exact("vfad.q", 1);
	set4(A, 2, 4, 6, 12);
	VRUN("vavg.q S200, C000");
	W[0] = 6;
	check_exact("vavg.q", 1);
	set4(A, 1, 2, 3, 0);
	set4(B, 4, 5, 6, 0);
	VRUN("vcrsp.t C200, C000, C100");
	set4(W, 2 * 6 - 3 * 5, 3 * 4 - 1 * 6, 1 * 5 - 2 * 4, 0);
	check_exact("vcrsp.t", 3);
	// The determinant of the pairs (1, 2) and (4, 5).
	VRUN("vdet.p S200, C000, C100");
	W[0] = 1 * 5 - 2 * 4;
	check_exact("vdet.p", 1);
	set4(A, -3, 0, 2, -0.5f);
	VRUN("vsgn.q C200, C000");
	set4(W, -1, 0, 1, -1);
	check_exact("vsgn.q", 4);
	VRUN("vocp.q C200, C000");
	set4(W, 4, 1, -1, 1.5f);
	check_exact("vocp.q", 4);
	VRUN("vabs.q C200, C000");
	set4(W, 3, 0, 2, 0.5f);
	check_exact("vabs.q", 4);
	VRUN("vneg.q C200, C000");
	set4(W, 3, -0.0f, -2, 0.5f);
	check_exact("vneg.q", 4);
	// vsbn: times 2 to the integer power in the second operand.
	{
		int32_t three = 3;
		set4(B, 0, 0, 0, 0);
		memcpy(B, &three, 4);
	}
	VRUN("vsbn.s S200, S000, S100");
	W[0] = -3 * 8;
	check_exact("vsbn.s", 1);
}

static void butterflies(void) {
	set4(A, 1, 2, 4, 8);
	VRUN("vbfy1.q C200, C000");
	set4(W, 3, -1, 12, -4);
	check_exact("vbfy1.q", 4);
	VRUN("vbfy2.q C200, C000");
	set4(W, 5, 10, -3, -6);
	check_exact("vbfy2.q", 4);
	set4(A, 8, 1, 4, 2);
	VRUN("vsrt1.q C200, C000");
	set4(W, 1, 8, 2, 4);
	check_exact("vsrt1.q", 4);
	VRUN("vsrt2.q C200, C000");
	set4(W, 2, 1, 4, 8);
	check_exact("vsrt2.q", 4);
	VRUN("vsrt3.q C200, C000");
	set4(W, 8, 1, 4, 2);
	check_exact("vsrt3.q", 4);
	VRUN("vsrt4.q C200, C000");
	set4(W, 8, 4, 1, 2);
	check_exact("vsrt4.q", 4);
}

static void constants(void) {
	VRUN("vzero.q C200");
	set4(W, 0, 0, 0, 0);
	check_exact("vzero.q", 4);
	VRUN("vone.q C200");
	set4(W, 1, 1, 1, 1);
	check_exact("vone.q", 4);
	VRUN("vidt.q C200");
	set4(W, 1, 0, 0, 0);
	check_exact("vidt.q C200", 4);
	VRUN("vidt.q C210");
	set4(W, 0, 0, 0, 0);
	set4(W + 4, 0, 1, 0, 0);
	check_exact("vidt.q C210", 8);
	VRUN("vmidt.q M200");
	memset(W, 0, sizeof W);
	W[0] = W[5] = W[10] = W[15] = 1;
	check_exact("vmidt.q", 16);
	VRUN("vmone.q M200");
	{
		int i;
		for (i = 0; i < 16; i++)
			W[i] = 1;
	}
	check_exact("vmone.q", 16);
	{
		uint32_t pi = 0x40490FDB;
		VRUN("vcst.s S200, VFPU_PI");
		memcpy(W, &pi, 4);
		check_exact("vcst.s VFPU_PI", 1);
	}
	{
		uint32_t half_pi = 0x3FC90FDB, sqrt2 = 0x3FB504F3;
		VRUN("vcst.s S200, VFPU_PI_2");
		memcpy(W, &half_pi, 4);
		check_exact("vcst.s VFPU_PI_2", 1);
		VRUN("vcst.s S200, VFPU_SQRT2");
		memcpy(W, &sqrt2, 4);
		check_exact("vcst.s VFPU_SQRT2", 1);
	}
}

static void prefixes(void) {
	set4(A, 1, -2, 3, 4);
	VRUN("vpfxs w, z, y, x\n vmov.q C200, C000");
	set4(W, 4, 3, -2, 1);
	check_exact("vpfxs swizzle", 4);
	VRUN("vpfxs -x, |y|, 1, 1/2\n vmov.q C200, C000");
	set4(W, -1, 2, 1, 0.5f);
	check_exact("vpfxs neg, abs, constants", 4);
	VRUN("vpfxs 0, 2, 3, 1/4\n vmov.q C200, C000");
	set4(W, 0, 2, 3, 0.25f);
	check_exact("vpfxs more constants", 4);
	set4(B, 10, 10, 10, 10);
	VRUN("vpfxt x, x, x, -x\n vadd.q C200, C000, C100");
	set4(W, 11, 8, 13, -6);
	check_exact("vpfxt", 4);
	// The destination: saturate to [0, 1] and [-1, 1], and a masked lane (stays 0).
	set4(A, 2, -3, 5, 0.25f);
	VRUN("vpfxd 0:1, -1:1, M,\n vmov.q C200, C000");
	set4(W, 1, -1, 0, 0.25f);
	check_exact("vpfxd", 4);
}

static void conversions(void) {
	int32_t want[4];
	set4(A, 2.5f, 3.5f, -2.5f, 1.4f);
	VRUN("vf2in.q C200, C000, 0");
	want[0] = 2, want[1] = 4, want[2] = -2, want[3] = 1;
	memcpy(W, want, 16);
	check_exact("vf2in.q (nearest even)", 4);
	set4(A, 2.7f, -2.7f, 2.1f, -2.1f);
	VRUN("vf2iz.q C200, C000, 0");
	want[0] = 2, want[1] = -2, want[2] = 2, want[3] = -2;
	memcpy(W, want, 16);
	check_exact("vf2iz.q (truncate)", 4);
	VRUN("vf2iu.q C200, C000, 0");
	want[0] = 3, want[1] = -2, want[2] = 3, want[3] = -2;
	memcpy(W, want, 16);
	check_exact("vf2iu.q (up)", 4);
	VRUN("vf2id.q C200, C000, 0");
	want[0] = 2, want[1] = -3, want[2] = 2, want[3] = -3;
	memcpy(W, want, 16);
	check_exact("vf2id.q (down)", 4);
	// The scale: times 2^n before converting.
	set4(A, 1.5f, -0.25f, 3, 0);
	VRUN("vf2iz.q C200, C000, 4");
	want[0] = 24, want[1] = -4, want[2] = 48, want[3] = 0;
	memcpy(W, want, 16);
	check_exact("vf2iz.q scale 4", 4);
	want[0] = 3, want[1] = -4, want[2] = 10, want[3] = 0;
	memcpy(A, want, 16);
	VRUN("vi2f.q C200, C000, 1");
	set4(W, 1.5f, -2, 5, 0);
	check_exact("vi2f.q scale 1", 4);
	// Halves: 1.0 = 0x3c00, -2.0 = 0xc000, 0.5 = 0x3800, 65504 = 0x7bff.
	set4(A, 1, -2, 0.5f, 65504);
	VRUN("vf2h.q C200, C000");
	{
		uint32_t h[2] = {0xc0003c00, 0x7bff3800};
		memcpy(W, h, 8);
	}
	check_exact("vf2h.q", 2);
	{
		uint32_t h[2] = {0xc0003c00, 0x7bff3800};
		memcpy(A, h, 8);
	}
	VRUN("vh2f.p C200, C000");
	set4(W, 1, -2, 0.5f, 65504);
	check_exact("vh2f.p", 4);
}

static void compares(void) {
	uint32_t cc;
	set4(A, 1, 5, 3, 7);
	set4(B, 2, 5, 1, 9);
	// vcmp sets CC bits 0-3 per lane, bit 4 if any, bit 5 if all.
	__asm__ volatile("lv.q C000, 0(%1)\n lv.q C100, 0(%2)\n vcmp.q LT, C000, C100\n mfvc %0, $131"
	                 : "=r"(cc)
	                 : "r"(A), "r"(B)
	                 : "memory");
	CHECK_EQ("vcmp.q LT cc", cc & 0x3f, 0x19);
	__asm__ volatile("lv.q C000, 0(%1)\n lv.q C100, 0(%2)\n vcmp.q LE, C000, C100\n mfvc %0, $131"
	                 : "=r"(cc)
	                 : "r"(A), "r"(B)
	                 : "memory");
	CHECK_EQ("vcmp.q LE cc", cc & 0x3f, 0x1b);
	__asm__ volatile("lv.q C000, 0(%1)\n vcmp.q TR, C000, C000\n mfvc %0, $131" : "=r"(cc) : "r"(A) : "memory");
	CHECK_EQ("vcmp.q TR cc", cc & 0x3f, 0x3f);
	// vcmovt: per lane (bit 6 form), take the source where the lane's CC bit is set.
	VRUN("vcmp.q LT, C000, C100\n vmov.q C200, C100\n vcmovt.q C200, C000, 6");
	set4(W, 1, 5, 1, 7);
	check_exact("vcmovt.q per lane", 4);
	VRUN("vcmp.q LT, C000, C100\n vmov.q C200, C100\n vcmovf.q C200, C000, 6");
	set4(W, 2, 5, 3, 9);
	check_exact("vcmovf.q per lane", 4);
	VRUN("vslt.q C200, C000, C100");
	set4(W, 1, 0, 0, 1);
	check_exact("vslt.q", 4);
	VRUN("vsge.q C200, C000, C100");
	set4(W, 0, 1, 1, 0);
	check_exact("vsge.q", 4);
}

static void matrices(void) {
	int i, r, c, k;
	for (i = 0; i < 16; i++) {
		A[i] = (float)(i % 5) - 2;
		B[i] = (float)((i * 3) % 7) - 3;
	}
	VRUN("vmmul.q M200, M000, M100");
	for (c = 0; c < 4; c++)
		for (r = 0; r < 4; r++) {
			float s = 0;
			for (k = 0; k < 4; k++)
				s += A[k * 4 + r] * B[c * 4 + k];
			W[c * 4 + r] = s;
		}
	check_exact("vmmul.q (a x b, libgum)", 16);
	// vtfm4: the transpose of M000 times C100.
	VRUN("vtfm4.q C200, M000, C100");
	for (i = 0; i < 4; i++) {
		float s = 0;
		for (k = 0; k < 4; k++)
			s += A[i * 4 + k] * B[k];
		W[i] = s;
	}
	check_exact("vtfm4.q (libgum)", 4);
	VRUN("vtfm3.t C200, M000, C100");
	for (i = 0; i < 3; i++)
		W[i] = A[i * 4] * B[0] + A[i * 4 + 1] * B[1] + A[i * 4 + 2] * B[2];
	check_exact("vtfm3.t", 3);
	// The transposed matrix (E) and rows (R).
	VRUN("vmmov.q M200, E000");
	for (c = 0; c < 4; c++)
		for (r = 0; r < 4; r++)
			W[c * 4 + r] = A[r * 4 + c];
	check_exact("vmmov.q transpose", 16);
	VRUN("vmov.q R200, C000");
	memset(W, 0, sizeof W);
	for (k = 0; k < 4; k++)
		W[k * 4] = A[k];
	check_exact("vmov.q row from column", 16);
	VRUN("vmscl.q M200, M000, S100");
	for (i = 0; i < 16; i++)
		W[i] = A[i] * B[0];
	check_exact("vmscl.q", 16);
	// Load and store a single, and move to and from a GPR.
	{
		uint32_t got, seven = bits(7.0f);
		__asm__ volatile("mtv %1, S312\n mfv %0, S312" : "=r"(got) : "r"(seven));
		CHECK_EQ("mtv / mfv", got, seven);
		A[5] = 42;
		__asm__ volatile("lv.s S300, 20(%0)\n sv.s S300, 0(%1)\n" : : "r"(A), "r"(R) : "memory");
		CHECK_EQ("lv.s / sv.s", bits(R[0]), bits(42.0f));
	}
}

// Single-lane transcendentals: R[0] = op(x).
#define TRANS(insn, x)                                                                   \
	do {                                                                                 \
		A[0] = (x);                                                                      \
		__asm__ volatile("lv.s S000, 0(%0)\n" insn " S200, S000\n sv.s S200, 0(%1)" : : "r"(A), "r"(R) \
		                 : "memory");                                                    \
	} while (0)

static void transcendentals(void) {
	TRANS("vrcp.s", 4);
	check_near("vrcp.s 4", 0.25f);
	TRANS("vnrcp.s", 4);
	check_near("vnrcp.s 4", -0.25f);
	TRANS("vrsq.s", 4);
	check_near("vrsq.s 4", 0.5f);
	TRANS("vsqrt.s", 16);
	check_near("vsqrt.s 16", 4);
	TRANS("vsin.s", 1);
	check_near("vsin.s 1 (quarter turn)", 1);
	TRANS("vsin.s", 0.5f);
	check_near("vsin.s 0.5", 0.70710678f);
	TRANS("vcos.s", 0);
	check_near("vcos.s 0", 1);
	TRANS("vcos.s", 2);
	check_near("vcos.s 2 (half turn)", -1);
	TRANS("vnsin.s", 1);
	check_near("vnsin.s 1", -1);
	TRANS("vexp2.s", 3);
	check_near("vexp2.s 3", 8);
	TRANS("vrexp2.s", 1);
	check_near("vrexp2.s 1", 0.5f);
	TRANS("vlog2.s", 8);
	check_near("vlog2.s 8", 3);
	TRANS("vasin.s", 1);
	check_near("vasin.s 1 (quarter turns)", 1);
	TRANS("vasin.s", 0.5f);
	check_near("vasin.s 0.5", 1.0f / 3);
}

int main(void) {
	arithmetic();
	butterflies();
	constants();
	prefixes();
	conversions();
	compares();
	matrices();
	transcendentals();
	kq_done("vfpu");
	return 0;
}
