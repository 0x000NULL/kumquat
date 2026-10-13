// Kumquat GE test program (MIT). Five pages of six 160x136 tiles, each tile one feature of the
// GE drawn through libpspgu: primitives and vertex formats, texture formats and functions, 3D
// (depth, culling, lighting, fog, perspective, clipping), stencil, alpha and colour tests, logic
// ops, mipmaps, curved surfaces, blending, morphing, skinning, render targets and transfers.
//
// After each page the program reads a few pixels back where the answer is exact (a flat colour,
// a logic op, a stencil mask) and checks them, then shows the page and prints "gu: page N shown".
// The harness hashes each shown page; those hashes are the goldens (pinned after review).
#include <pspkernel.h>
#include <pspdisplay.h>
#include <pspge.h>
#include <pspgu.h>
#include <math.h>
#include <stdio.h>
#include <string.h>
#include "kq.h"

PSP_MODULE_INFO("kq gu", 0, 1, 0);
PSP_MAIN_THREAD_ATTR(THREAD_ATTR_USER);

#define BUF_W 512
#define SCR_W 480
#define SCR_H 272
#define TILE_W 160
#define TILE_H 136
// VRAM offsets: two 8888 colour buffers, a 16-bit depth buffer, a 128x64 5650 render target.
#define FB0 0x000000
#define FB1 0x088000
#define ZB 0x110000
#define RT 0x154000

static unsigned int __attribute__((aligned(16))) list[262144];
static void *draw_fb = (void *)FB0;

struct CV {
	uint32_t color;
	float x, y, z;
};
struct TV {
	float u, v;
	float x, y, z;
};
struct TCV {
	float u, v;
	uint32_t color;
	float x, y, z;
};
struct NV {
	float nx, ny, nz;
	float x, y, z;
};
struct SV16 {
	uint16_t color;
	int16_t x, y, z;
};
struct WV {
	float w[2];
	uint32_t color;
	float x, y, z;
};

// ---- matrices (column vectors; x, y, z are the basis columns, w the translation) ----

static void m_ident(ScePspFMatrix4 *m) {
	memset(m, 0, sizeof *m);
	m->x.x = m->y.y = m->z.z = m->w.w = 1.0f;
}

static void m_persp(ScePspFMatrix4 *m, float fovy, float aspect, float n, float f) {
	float c = 1.0f / tanf(fovy * (GU_PI / 360.0f));
	memset(m, 0, sizeof *m);
	m->x.x = c / aspect;
	m->y.y = c;
	m->z.z = (f + n) / (n - f);
	m->z.w = -1.0f;
	m->w.z = 2.0f * f * n / (n - f);
}

// Rotation about x (rx), then y (ry), in degrees, then a translation.
static void m_world(ScePspFMatrix4 *m, float rx, float ry, float tx, float ty, float tz) {
	float a = rx * (GU_PI / 180.0f), b = ry * (GU_PI / 180.0f);
	float ca = cosf(a), sa = sinf(a), cb = cosf(b), sb = sinf(b);
	m_ident(m);
	// Ry * Rx applied to the basis vectors.
	m->x.x = cb, m->x.y = 0, m->x.z = -sb;
	m->y.x = sa * sb, m->y.y = ca, m->y.z = sa * cb;
	m->z.x = ca * sb, m->z.y = -sa, m->z.z = ca * cb;
	m->w.x = tx, m->w.y = ty, m->w.z = tz;
}

// ---- textures (built at start) ----

static uint32_t __attribute__((aligned(16))) tex_check[16 * 16];  // 8888, 4x4 cells
static uint32_t __attribute__((aligned(16))) tex_grad[8 * 8];     // 8888 ramp, for bilinear
static uint16_t __attribute__((aligned(16))) tex_5650[16 * 16];
static uint16_t __attribute__((aligned(16))) tex_5551[16 * 16];
static uint16_t __attribute__((aligned(16))) tex_4444[16 * 16];
static uint8_t __attribute__((aligned(16))) tex_t4[16 * 16 / 2];
static uint8_t __attribute__((aligned(16))) tex_t8[16 * 16];
static uint32_t __attribute__((aligned(16))) clut16[16];
static uint16_t __attribute__((aligned(16))) clut256[256];
static uint32_t __attribute__((aligned(16))) tex_swz_src[32 * 8];
static uint32_t __attribute__((aligned(16))) tex_swz[32 * 8];
static uint32_t __attribute__((aligned(16))) tex_dxt1[4 * 2];  // 8x8: 2x2 blocks of 8 bytes
static uint32_t __attribute__((aligned(16))) tex_alpha[16 * 16];
static uint32_t __attribute__((aligned(16))) tex_key[16 * 16];
static uint32_t __attribute__((aligned(16))) mip0[32 * 32], mip1[16 * 16], mip2[8 * 8];
static uint32_t __attribute__((aligned(16))) copy_src[32 * 32];

static uint16_t rgb5650(int r, int g, int b) {
	return (uint16_t)((r >> 3) | ((g >> 2) << 5) | ((b >> 3) << 11));
}

static void make_textures(void) {
	int x, y, i;
	for (y = 0; y < 16; y++)
		for (x = 0; x < 16; x++) {
			int on = ((x >> 2) ^ (y >> 2)) & 1;
			tex_check[y * 16 + x] = on ? 0xffffffff : 0xff2040c0;
			tex_5650[y * 16 + x] = rgb5650(x * 16, y * 16, on ? 255 : 0);
			tex_5551[y * 16 + x] = (uint16_t)((x << 1) | ((y << 1) << 5) | (on ? 0x1f << 10 : 0) | ((x + y) & 1 ? 0x8000 : 0));
			tex_4444[y * 16 + x] = (uint16_t)(x | (y << 4) | ((on ? 15 : 4) << 8) | (15 << 12));
			tex_t8[y * 16 + x] = (uint8_t)(x * 16 + y);
			tex_alpha[y * 16 + x] = ((uint32_t)(x * 17) << 24) | 0x0000ff00 | (y * 17);
			tex_key[y * 16 + x] = on ? 0xffff00ff : 0xff00c0ff;
		}
	for (i = 0; i < 16 * 16 / 2; i++) {
		int x0 = (2 * i) % 16, y0 = (2 * i) / 16;
		tex_t4[i] = (uint8_t)(((x0 + y0) & 15) | (((x0 + 1 + y0) & 15) << 4));
	}
	for (i = 0; i < 16; i++)
		clut16[i] = 0xff000000 | (i * 17) | ((255 - i * 17) << 8) | ((i & 1) ? 0xff0000 : 0);
	for (i = 0; i < 256; i++)
		clut256[i] = rgb5650(i, (i * 7) & 255, 255 - i);
	for (y = 0; y < 8; y++)
		for (x = 0; x < 8; x++)
			tex_grad[y * 8 + x] = 0xff000000 | ((x * 36) << 0) | ((y * 36) << 8) | (((x + y) & 1) ? 0xff0000 : 0);
	// Swizzled: a 32x8 8888 texture in blocks of 16 bytes (4 texels) by 8 rows.
	for (y = 0; y < 8; y++)
		for (x = 0; x < 32; x++)
			tex_swz_src[y * 32 + x] = 0xff000000 | (x * 8) | ((y * 32) << 8) | (((x / 4 + y) & 1) ? 0x800000 : 0);
	for (y = 0; y < 8; y++)
		for (x = 0; x < 32; x++) {
			int block = x / 4, within = x % 4;
			tex_swz[block * 32 + y * 4 + within] = tex_swz_src[y * 32 + x];
		}
	// DXT1 (the PSP's block order: 32 index bits, then the two 565 colours). Four blocks:
	// red/yellow, green/cyan, blue/magenta, white/black, each a different index pattern.
	{
		static const uint16_t c[4][2] = {
		    {0xf800, 0xffe0}, {0x07e0, 0x07ff}, {0x001f, 0xf81f}, {0xffff, 0x0000}};
		static const uint32_t idx[4] = {0x00000000, 0x55555555, 0xe4e4e4e4, 0x1b1b1b1b};
		for (i = 0; i < 4; i++) {
			tex_dxt1[2 * i] = idx[i];
			tex_dxt1[2 * i + 1] = c[i][0] | ((uint32_t)c[i][1] << 16);
		}
	}
	// Mipmap levels: red, green and blue checkers of 4-texel cells.
	for (y = 0; y < 32; y++)
		for (x = 0; x < 32; x++)
			mip0[y * 32 + x] = ((x / 4 + y / 4) & 1) ? 0xff0000ff : 0xff000080;
	for (y = 0; y < 16; y++)
		for (x = 0; x < 16; x++)
			mip1[y * 16 + x] = ((x / 2 + y / 2) & 1) ? 0xff00ff00 : 0xff008000;
	for (y = 0; y < 8; y++)
		for (x = 0; x < 8; x++)
			mip2[y * 8 + x] = ((x + y) & 1) ? 0xffff0000 : 0xff800000;
	for (y = 0; y < 32; y++)
		for (x = 0; x < 32; x++)
			copy_src[y * 32 + x] = 0xff000000 | (x * 8) | ((y * 8) << 8) | (((x ^ y) & 8) ? 0xc00000 : 0);
	sceKernelDcacheWritebackAll();
}

// ---- tiles ----

static int tx0, ty0;

static void reset_state(void) {
	static const int caps[] = {GU_TEXTURE_2D, GU_BLEND, GU_ALPHA_TEST, GU_DEPTH_TEST, GU_CULL_FACE,
	                           GU_LIGHTING, GU_FOG, GU_STENCIL_TEST, GU_COLOR_LOGIC_OP, GU_DITHER,
	                           GU_COLOR_TEST, GU_LIGHT0, GU_LIGHT1, GU_LIGHT2, GU_LIGHT3};
	unsigned i;
	ScePspFMatrix4 m;
	for (i = 0; i < sizeof caps / sizeof caps[0]; i++)
		sceGuDisable(caps[i]);
	sceGuShadeModel(GU_SMOOTH);
	sceGuColor(0xffffffff);
	sceGuPixelMask(0);
	sceGuTexScale(1.0f, 1.0f);
	sceGuTexOffset(0.0f, 0.0f);
	sceGuTexMapMode(GU_TEXTURE_COORDS, 0, 0);
	sceGuTexWrap(GU_REPEAT, GU_REPEAT);
	sceGuTexFilter(GU_NEAREST, GU_NEAREST);
	sceGuTexFunc(GU_TFX_MODULATE, GU_TCC_RGBA);
	sceGuTexLevelMode(GU_TEXTURE_AUTO, 0.0f);
	sceGuDepthFunc(GU_GEQUAL);
	sceGuDepthMask(GU_FALSE);
	sceGuFrontFace(GU_CW);
	m_ident(&m);
	sceGuSetMatrix(GU_MODEL, &m);
	sceGuSetMatrix(GU_VIEW, &m);
	m_persp(&m, 60.0f, (float)TILE_W / TILE_H, 0.5f, 100.0f);
	sceGuSetMatrix(GU_PROJECTION, &m);
}

// Selects tile t (0-5), clears it to a shade of grey, and resets the state.
static void tile(int t) {
	tx0 = (t % 3) * TILE_W;
	ty0 = (t / 3) * TILE_H;
	sceGuScissor(tx0, ty0, TILE_W, TILE_H);
	sceGuViewport(2048 - SCR_W / 2 + tx0 + TILE_W / 2, 2048 - SCR_H / 2 + ty0 + TILE_H / 2, TILE_W, TILE_H);
	reset_state();
	sceGuClearColor(0xff202020 + 0x00080808 * (uint32_t)t);
	sceGuClearDepth(0);
	sceGuClearStencil(0);
	sceGuClear(GU_COLOR_BUFFER_BIT | GU_DEPTH_BUFFER_BIT | GU_STENCIL_BUFFER_BIT);
}

// A through-mode sprite with a colour, in tile coordinates.
static void sprite(int x0, int y0, int x1, int y1, uint32_t color) {
	struct CV *v = sceGuGetMemory(2 * sizeof(struct CV));
	v[0] = (struct CV){color, (float)(tx0 + x0), (float)(ty0 + y0), 0};
	v[1] = (struct CV){color, (float)(tx0 + x1), (float)(ty0 + y1), 0};
	sceGuDrawArray(GU_SPRITES, GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_2D, 2, 0, v);
}

// A through-mode textured sprite (texels u0,v0 .. u1,v1).
static void tsprite(int x0, int y0, int x1, int y1, float u0, float v0, float u1, float v1) {
	struct TV *v = sceGuGetMemory(2 * sizeof(struct TV));
	v[0] = (struct TV){u0, v0, (float)(tx0 + x0), (float)(ty0 + y0), 0};
	v[1] = (struct TV){u1, v1, (float)(tx0 + x1), (float)(ty0 + y1), 0};
	sceGuDrawArray(GU_SPRITES, GU_TEXTURE_32BITF | GU_VERTEX_32BITF | GU_TRANSFORM_2D, 2, 0, v);
}

static void tri2d(uint32_t c0, uint32_t c1, uint32_t c2, float x0, float y0, float x1, float y1, float x2, float y2) {
	struct CV *v = sceGuGetMemory(3 * sizeof(struct CV));
	v[0] = (struct CV){c0, tx0 + x0, ty0 + y0, 0};
	v[1] = (struct CV){c1, tx0 + x1, ty0 + y1, 0};
	v[2] = (struct CV){c2, tx0 + x2, ty0 + y2, 0};
	sceGuDrawArray(GU_TRIANGLES, GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_2D, 3, 0, v);
}

static void texture8888(void *p, int w, int h) {
	sceGuEnable(GU_TEXTURE_2D);
	sceGuTexMode(GU_PSM_8888, 0, 0, 0);
	sceGuTexImage(0, w, h, w, p);
}

// ---- page 0: primitives and vertex formats ----

static void p0_triangles(void) {
	tri2d(0xff0000ff, 0xff00ff00, 0xffff0000, 10, 120, 40, 10, 75, 120);
	sceGuShadeModel(GU_FLAT);
	tri2d(0xff0000ff, 0xff00ff00, 0xffffff00, 85, 120, 115, 10, 150, 120);
}

static void p0_strips(void) {
	struct CV *v = sceGuGetMemory(12 * sizeof(struct CV));
	int i;
	for (i = 0; i < 6; i++) {
		v[i] = (struct CV){0xff000000 | (i * 0x2a2a00) | 0xff, tx0 + 10.0f + i * 12, ty0 + 20.0f + (i & 1) * 40, 0};
	}
	sceGuDrawArray(GU_TRIANGLE_STRIP, GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_2D, 6, 0, v);
	// A fan: a centre and five rim points.
	v += 6;
	v[0] = (struct CV){0xffffffff, tx0 + 115.0f, ty0 + 90.0f, 0};
	for (i = 0; i < 5; i++) {
		float a = i * (GU_PI / 4);
		v[1 + i] = (struct CV){0xff00ff00 | (i * 0x30), tx0 + 115.0f + 40 * cosf(a), ty0 + 90.0f - 40 * sinf(a), 0};
	}
	sceGuDrawArray(GU_TRIANGLE_FAN, GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_2D, 6, 0, v);
}

static void p0_lines(void) {
	struct CV *v = sceGuGetMemory(24 * sizeof(struct CV));
	int i;
	for (i = 0; i < 8; i++) {
		float a = i * (GU_PI / 8);
		v[2 * i] = (struct CV){0xff00ffff, tx0 + 50.0f, ty0 + 50.0f, 0};
		v[2 * i + 1] = (struct CV){0xff0000ff | (i << 13), tx0 + 50 + 40 * cosf(a), ty0 + 50 + 40 * sinf(a), 0};
	}
	sceGuDrawArray(GU_LINES, GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_2D, 16, 0, v);
	v += 16;
	for (i = 0; i < 5; i++)
		v[i] = (struct CV){0xffff8000, tx0 + 100.0f + (i & 1) * 50, ty0 + 10.0f + i * 25, 0};
	sceGuDrawArray(GU_LINE_STRIP, GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_2D, 5, 0, v);
	v += 5;
	for (i = 0; i < 3; i++)
		v[i] = (struct CV){0xffffffff, tx0 + 20.0f + i * 10, ty0 + 120.0f, 0};
	sceGuDrawArray(GU_POINTS, GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_2D, 3, 0, v);
}

static void p0_sprites(void) {
	sprite(10, 10, 90, 70, 0xff0000ff);
	sprite(50, 40, 130, 100, 0xff00ff00);
	sprite(90, 70, 150, 126, 0xffff0000);
	sprite(20, 90, 21, 91, 0xffffffff);  // one pixel
}

// 16-bit positions and 5650 colours, indexed with 8-bit indices.
static void p0_formats(void) {
	static const uint8_t __attribute__((aligned(16))) idx[6] = {0, 1, 2, 2, 1, 3};
	struct SV16 *v = sceGuGetMemory(4 * sizeof(struct SV16));
	v[0] = (struct SV16){rgb5650(255, 0, 0), (int16_t)(tx0 + 20), (int16_t)(ty0 + 20), 0};
	v[1] = (struct SV16){rgb5650(0, 255, 0), (int16_t)(tx0 + 140), (int16_t)(ty0 + 20), 0};
	v[2] = (struct SV16){rgb5650(0, 0, 255), (int16_t)(tx0 + 20), (int16_t)(ty0 + 116), 0};
	v[3] = (struct SV16){rgb5650(255, 255, 255), (int16_t)(tx0 + 140), (int16_t)(ty0 + 116), 0};
	sceKernelDcacheWritebackAll();
	sceGuDrawArray(GU_TRIANGLES, GU_INDEX_8BIT | GU_COLOR_5650 | GU_VERTEX_16BIT | GU_TRANSFORM_2D, 6, idx, v);
}

// Scissor inside the tile, and a clear of colour only.
static void p0_scissor(void) {
	sceGuScissor(tx0 + 30, ty0 + 30, 100, 76);
	sceGuClearColor(0xff808000);
	sceGuClear(GU_COLOR_BUFFER_BIT);
	sceGuScissor(tx0 + 50, ty0 + 50, 60, 36);
	sprite(0, 0, TILE_W, TILE_H, 0xff00c0ff);
}

// ---- page 1: textures ----

static void p1_nearest(void) {
	texture8888(tex_check, 16, 16);
	tsprite(8, 8, 72, 72, 0, 0, 16, 16);              // 4x magnified
	tsprite(80, 8, 152, 72, 0, 0, 32, 32);            // repeated twice
	sceGuTexWrap(GU_CLAMP, GU_CLAMP);
	tsprite(8, 80, 152, 128, -8, -8, 24, 8);          // clamped at the edges
}

static void p1_bilinear(void) {
	texture8888(tex_grad, 8, 8);
	sceGuTexFilter(GU_LINEAR, GU_LINEAR);
	sceGuTexWrap(GU_CLAMP, GU_CLAMP);
	tsprite(8, 8, 152, 128, 0, 0, 8, 8);
}

static void p1_16bit(void) {
	sceGuEnable(GU_TEXTURE_2D);
	sceGuTexMode(GU_PSM_5650, 0, 0, 0);
	sceGuTexImage(0, 16, 16, 16, tex_5650);
	tsprite(4, 8, 52, 72, 0, 0, 16, 16);
	sceGuTexMode(GU_PSM_5551, 0, 0, 0);
	sceGuTexImage(0, 16, 16, 16, tex_5551);
	sceGuEnable(GU_BLEND);
	sceGuBlendFunc(GU_ADD, GU_SRC_ALPHA, GU_ONE_MINUS_SRC_ALPHA, 0, 0);
	tsprite(56, 8, 104, 72, 0, 0, 16, 16);
	sceGuDisable(GU_BLEND);
	sceGuTexMode(GU_PSM_4444, 0, 0, 0);
	sceGuTexImage(0, 16, 16, 16, tex_4444);
	tsprite(108, 8, 156, 72, 0, 0, 16, 16);
	// Swizzled 8888.
	sceGuTexMode(GU_PSM_8888, 0, 0, 1);
	sceGuTexImage(0, 32, 8, 32, tex_swz);
	tsprite(8, 84, 152, 120, 0, 0, 32, 8);
}

static void p1_clut(void) {
	sceGuEnable(GU_TEXTURE_2D);
	sceGuClutMode(GU_PSM_8888, 0, 0xff, 0);
	sceGuClutLoad(16 / 8, clut16);
	sceGuTexMode(GU_PSM_T4, 0, 0, 0);
	sceGuTexImage(0, 16, 16, 16, tex_t4);
	tsprite(8, 8, 72, 72, 0, 0, 16, 16);
	sceGuClutMode(GU_PSM_5650, 0, 0xff, 0);
	sceGuClutLoad(256 / 16, clut256);
	sceGuTexMode(GU_PSM_T8, 0, 0, 0);
	sceGuTexImage(0, 16, 16, 16, tex_t8);
	tsprite(80, 8, 152, 72, 0, 0, 16, 16);
	// The CLUT shift and mask: index >> 4 & 0xf picks from the first 16 entries.
	sceGuClutMode(GU_PSM_5650, 4, 0x0f, 0);
	tsprite(8, 80, 152, 128, 0, 0, 16, 16);
}

static void p1_dxt(void) {
	sceGuEnable(GU_TEXTURE_2D);
	sceGuTexMode(GU_PSM_DXT1, 0, 0, 0);
	sceGuTexImage(0, 8, 8, 8, tex_dxt1);
	tsprite(16, 4, 144, 132, 0, 0, 8, 8);
}

static void p1_texfunc(void) {
	static const int funcs[5] = {GU_TFX_MODULATE, GU_TFX_DECAL, GU_TFX_BLEND, GU_TFX_REPLACE, GU_TFX_ADD};
	int i;
	texture8888(tex_alpha, 16, 16);
	sceGuTexEnvColor(0xffff0000);
	for (i = 0; i < 5; i++) {
		struct TCV *v = sceGuGetMemory(2 * sizeof(struct TCV));
		int x = 4 + (i % 3) * 52, y = 8 + (i / 3) * 64;
		sceGuTexFunc(funcs[i], GU_TCC_RGBA);
		v[0] = (struct TCV){0, 0, 0xff4080ff, (float)(tx0 + x), (float)(ty0 + y), 0};
		v[1] = (struct TCV){16, 16, 0xff4080ff, (float)(tx0 + x + 48), (float)(ty0 + y + 56), 0};
		sceGuDrawArray(GU_SPRITES, GU_TEXTURE_32BITF | GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_2D, 2, 0, v);
	}
	// TCC_RGB: the texture's alpha is ignored.
	sceGuTexFunc(GU_TFX_REPLACE, GU_TCC_RGB);
	sceGuEnable(GU_BLEND);
	sceGuBlendFunc(GU_ADD, GU_SRC_ALPHA, GU_ONE_MINUS_SRC_ALPHA, 0, 0);
	tsprite(108, 72, 156, 128, 0, 0, 16, 16);
}

// ---- page 2: 3D ----

static void set_world(float rx, float ry, float tx, float ty, float tz) {
	ScePspFMatrix4 m;
	m_world(&m, rx, ry, tx, ty, tz);
	sceGuSetMatrix(GU_MODEL, &m);
}

static void quad3d(uint32_t c, float x0, float y0, float z0, float x1, float y1, float z1, float x2, float y2, float z2, float x3, float y3, float z3) {
	struct CV *v = sceGuGetMemory(4 * sizeof(struct CV));
	v[0] = (struct CV){c, x0, y0, z0};
	v[1] = (struct CV){c, x1, y1, z1};
	v[2] = (struct CV){c, x3, y3, z3};
	v[3] = (struct CV){c, x2, y2, z2};
	sceGuDrawArray(GU_TRIANGLE_STRIP, GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_3D, 4, 0, v);
}

static void p2_depth(void) {
	sceGuEnable(GU_DEPTH_TEST);
	set_world(0, 0, 0, 0, -4);
	// A red quad tilted back, and a green one tilted forward, crossing.
	quad3d(0xff0000ff, -1.2f, -1, -1, 1.2f, -1, -1, 1.2f, 1, 1, -1.2f, 1, 1);
	quad3d(0xff00ff00, -1, -1.2f, 1, 1, -1.2f, 1, 1, 1.2f, -1, -1, 1.2f, -1);
}

static void p2_cube(void) {
	// Each face clockwise seen from outside (front faces with GU_CW).
	static const float f[6][4][3] = {
	    {{-1, -1, 1}, {-1, 1, 1}, {1, 1, 1}, {1, -1, 1}},       // +z
	    {{1, -1, -1}, {1, 1, -1}, {-1, 1, -1}, {-1, -1, -1}},   // -z
	    {{1, -1, 1}, {1, 1, 1}, {1, 1, -1}, {1, -1, -1}},       // +x
	    {{-1, -1, -1}, {-1, 1, -1}, {-1, 1, 1}, {-1, -1, 1}},   // -x
	    {{-1, 1, 1}, {-1, 1, -1}, {1, 1, -1}, {1, 1, 1}},       // +y
	    {{-1, -1, -1}, {-1, -1, 1}, {1, -1, 1}, {1, -1, -1}}};  // -y
	static const uint32_t col[6] = {0xff0000ff, 0xff00ffff, 0xff00ff00, 0xffffff00, 0xffff0000, 0xffff00ff};
	struct CV *v = sceGuGetMemory(36 * sizeof(struct CV));
	int i, k;
	static const int order[6] = {0, 1, 2, 0, 2, 3};
	for (i = 0; i < 6; i++)
		for (k = 0; k < 6; k++) {
			const float *p = f[i][order[k]];
			v[i * 6 + k] = (struct CV){col[i], p[0], p[1], p[2]};
		}
	sceGuEnable(GU_CULL_FACE);
	set_world(30, 40, 0, 0, -5);
	sceGuDrawArray(GU_TRIANGLES, GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_3D, 36, 0, v);
}

// A lit sphere: a directional white light with specular, a red point light, ambient.
static void p2_lighting(void) {
	enum { SLICES = 16, STACKS = 10 };
	struct NV *v = sceGuGetMemory(SLICES * STACKS * 6 * sizeof(struct NV));
	int i, j, n = 0;
	ScePspFVector3 dir = {-1, 1, 1}, pos = {2, -1, 1};
	for (j = 0; j < STACKS; j++)
		for (i = 0; i < SLICES; i++) {
			int c;
			float p[4][3];
			for (c = 0; c < 4; c++) {
				float a = (i + (c & 1)) * (2 * GU_PI / SLICES), b = (j + (c >> 1)) * (GU_PI / STACKS);
				p[c][0] = sinf(b) * cosf(a);
				p[c][1] = cosf(b);
				p[c][2] = sinf(b) * sinf(a);
			}
			static const int order[6] = {0, 2, 1, 1, 2, 3};
			for (c = 0; c < 6; c++) {
				const float *q = p[order[c]];
				v[n++] = (struct NV){q[0], q[1], q[2], q[0], q[1], q[2]};
			}
		}
	sceGuEnable(GU_DEPTH_TEST);
	sceGuEnable(GU_LIGHTING);
	sceGuEnable(GU_LIGHT0);
	sceGuEnable(GU_LIGHT1);
	sceGuLight(0, GU_DIRECTIONAL, GU_DIFFUSE_AND_SPECULAR, &dir);
	sceGuLightColor(0, GU_DIFFUSE, 0xffc0c0c0);
	sceGuLightColor(0, GU_SPECULAR, 0xffffffff);
	sceGuLight(1, GU_POINTLIGHT, GU_DIFFUSE, &pos);
	sceGuLightColor(1, GU_DIFFUSE, 0xff0000ff);
	sceGuLightAtt(1, 0.0f, 0.5f, 0.0f);
	sceGuSpecular(12.0f);
	sceGuAmbient(0xff202020);
	sceGuColor(0xffff8040);  // the material (ambient, diffuse, specular)
	sceGuColorMaterial(GU_AMBIENT | GU_DIFFUSE | GU_SPECULAR);
	set_world(0, 0, 0, 0, -3);
	sceGuDrawArray(GU_TRIANGLES, GU_NORMAL_32BITF | GU_VERTEX_32BITF | GU_TRANSFORM_3D, n, 0, v);
}

// A floor receding into fog.
static void p2_fog(void) {
	sceGuEnable(GU_FOG);
	sceGuFog(3.0f, 12.0f, 0xffc0a080);
	set_world(0, 0, 0, -1, 0);
	quad3d(0xff00a000, -4, 0, -1, 4, 0, -1, 4, 0, -14, -4, 0, -14);
	quad3d(0xff0000c0, -0.5f, 0, -2, 0.5f, 0, -2, 0.5f, 1.5f, -2, -0.5f, 1.5f, -2);
}

// A perspective-correct textured floor.
static void p2_perspective(void) {
	struct TV *v = sceGuGetMemory(4 * sizeof(struct TV));
	v[0] = (struct TV){0, 0, -3, 0, -1};
	v[1] = (struct TV){4, 0, 3, 0, -1};
	v[2] = (struct TV){0, 8, -3, 0, -14};
	v[3] = (struct TV){4, 8, 3, 0, -14};
	texture8888(tex_check, 16, 16);
	set_world(0, 0, 0, -1, 0);
	sceGuDrawArray(GU_TRIANGLE_STRIP, GU_TEXTURE_32BITF | GU_VERTEX_32BITF | GU_TRANSFORM_3D, 4, 0, v);
}

// A triangle reaching behind the eye: clipped at the near side.
static void p2_clip(void) {
	struct CV *v = sceGuGetMemory(3 * sizeof(struct CV));
	v[0] = (struct CV){0xff0000ff, -2, -1, -4};
	v[1] = (struct CV){0xff00ff00, 2, -1, -4};
	v[2] = (struct CV){0xffff0000, 0, -1, 3};
	set_world(0, 0, 0, 0, 0);
	sceGuDrawArray(GU_TRIANGLES, GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_3D, 3, 0, v);
}

// ---- page 3: tests and ops, mipmaps, curves ----

static void p3_stencil(void) {
	struct CV *v = sceGuGetMemory(18 * sizeof(struct CV));
	int i;
	// Write stencil 1 inside a hexagon, without touching the colour.
	v[0] = (struct CV){0xffffffff, tx0 + 80.0f, ty0 + 68.0f, 0};
	for (i = 0; i <= 6; i++) {
		float a = i * (GU_PI / 3);
		v[1 + i] = (struct CV){0xffffffff, tx0 + 80 + 55 * cosf(a), ty0 + 68 + 55 * sinf(a), 0};
	}
	sceGuEnable(GU_STENCIL_TEST);
	sceGuStencilFunc(GU_ALWAYS, 1, 0xff);
	sceGuStencilOp(GU_KEEP, GU_KEEP, GU_REPLACE);
	sceGuPixelMask(0x00ffffff);
	sceGuDrawArray(GU_TRIANGLE_FAN, GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_2D, 8, 0, v);
	sceGuPixelMask(0);
	// Then a gradient where the stencil is 1.
	sceGuStencilFunc(GU_EQUAL, 1, 0xff);
	sceGuStencilOp(GU_KEEP, GU_KEEP, GU_KEEP);
	v += 8;
	v[0] = (struct CV){0xff0000ff, (float)tx0, (float)ty0, 0};
	v[1] = (struct CV){0xff00ff00, (float)tx0 + TILE_W, (float)ty0, 0};
	v[2] = (struct CV){0xffff0000, (float)tx0, (float)ty0 + TILE_H, 0};
	v[3] = (struct CV){0xffffffff, (float)tx0 + TILE_W, (float)ty0 + TILE_H, 0};
	sceGuDrawArray(GU_TRIANGLE_STRIP, GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_2D, 4, 0, v);
}

static void p3_alpha_test(void) {
	texture8888(tex_alpha, 16, 16);
	sceGuTexFunc(GU_TFX_REPLACE, GU_TCC_RGBA);
	sceGuEnable(GU_ALPHA_TEST);
	sceGuAlphaFunc(GU_GREATER, 0x80, 0xff);
	tsprite(8, 8, 152, 64, 0, 0, 16, 16);
	sceGuAlphaFunc(GU_LEQUAL, 0x40, 0xff);
	tsprite(8, 72, 152, 128, 0, 0, 16, 16);
}

static void p3_logic(void) {
	static const int ops[6] = {GU_XOR, GU_AND, GU_OR, GU_INVERTED, GU_COPY_INVERTED, GU_NOR};
	int i;
	for (i = 0; i < 6; i++) {
		int x = 4 + (i % 3) * 52, y = 8 + (i / 3) * 64;
		sprite(x, y, x + 48, y + 40, 0xff3080f0);
		sceGuEnable(GU_COLOR_LOGIC_OP);
		sceGuLogicalOp(ops[i]);
		sprite(x + 16, y + 16, x + 48, y + 56, 0xff00ff55);
		sceGuDisable(GU_COLOR_LOGIC_OP);
	}
}

static void p3_mipmaps(void) {
	struct TV *v = sceGuGetMemory(4 * sizeof(struct TV));
	v[0] = (struct TV){0, 0, -3, 0, -1};
	v[1] = (struct TV){1, 0, 3, 0, -1};
	v[2] = (struct TV){0, 6, -3, 0, -30};
	v[3] = (struct TV){1, 6, 3, 0, -30};
	sceGuEnable(GU_TEXTURE_2D);
	sceGuTexMode(GU_PSM_8888, 2, 0, 0);
	sceGuTexImage(0, 32, 32, 32, mip0);
	sceGuTexImage(1, 16, 16, 16, mip1);
	sceGuTexImage(2, 8, 8, 8, mip2);
	sceGuTexFilter(GU_NEAREST_MIPMAP_NEAREST, GU_NEAREST);
	sceGuTexLevelMode(GU_TEXTURE_AUTO, 0.0f);
	set_world(0, 0, 0, -1, 0);
	sceGuDrawArray(GU_TRIANGLE_STRIP, GU_TEXTURE_32BITF | GU_VERTEX_32BITF | GU_TRANSFORM_3D, 4, 0, v);
}

static void p3_bezier(void) {
	struct CV *v = sceGuGetMemory(16 * sizeof(struct CV));
	int i, j;
	for (j = 0; j < 4; j++)
		for (i = 0; i < 4; i++) {
			float h = ((i == 1 || i == 2) && (j == 1 || j == 2)) ? 1.5f : 0.0f;
			uint32_t c = 0xff000000 | (i * 85) | ((j * 85) << 8) | (h > 0 ? 0xff0000 : 0);
			v[j * 4 + i] = (struct CV){c, i - 1.5f, h - 0.5f, j - 1.5f};
		}
	sceGuEnable(GU_DEPTH_TEST);
	sceGuPatchDivide(8, 8);
	sceGuPatchPrim(GU_TRIANGLE_STRIP);
	set_world(35, 20, 0, 0, -5);
	sceGuDrawBezier(GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_3D, 4, 4, 0, v);
}

static void p3_spline(void) {
	struct CV *v = sceGuGetMemory(25 * sizeof(struct CV));
	int i, j;
	for (j = 0; j < 5; j++)
		for (i = 0; i < 5; i++) {
			float h = ((i + j) & 1) ? 0.8f : -0.4f;
			v[j * 5 + i] = (struct CV){0xff00ffff, i - 2.0f, h, j - 2.0f};
		}
	sceGuPatchDivide(4, 4);
	sceGuPatchPrim(GU_LINE_STRIP);
	set_world(35, 20, 0, 0, -5);
	sceGuDrawSpline(GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_3D, 5, 5, 0, 0, 0, v);
	sceGuPatchPrim(GU_POINTS);
	set_world(35, 20, 0, -0.5f, -5);
	for (j = 0; j < 25; j++)
		v[j].color = 0xffff00ff;
	sceGuDrawSpline(GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_3D, 5, 5, 3, 3, 0, v);
}

// ---- page 4: blending, morphing, skinning, colour test, render target, transfer ----

static void p4_blend(void) {
	static const int eq[6] = {GU_ADD, GU_ADD, GU_SUBTRACT, GU_REVERSE_SUBTRACT, GU_MIN, GU_MAX};
	int i;
	for (i = 0; i < 6; i++) {
		int x = 4 + (i % 3) * 52, y = 8 + (i / 3) * 64;
		sprite(x, y, x + 48, y + 40, 0xff806040);
		sceGuEnable(GU_BLEND);
		if (i == 1)
			sceGuBlendFunc(GU_ADD, GU_FIX, GU_FIX, 0x404040, 0xc0c0c0);
		else
			sceGuBlendFunc(eq[i], GU_SRC_ALPHA, GU_ONE_MINUS_SRC_ALPHA, 0, 0);
		sprite(x + 16, y + 16, x + 48, y + 56, 0x8040c0ff);
		sceGuDisable(GU_BLEND);
	}
}

static void p4_morph(void) {
	// Two copies of each vertex: a small triangle and a large one, blended 30/70.
	struct CV *v = sceGuGetMemory(6 * sizeof(struct CV));
	v[0] = (struct CV){0xff0000ff, 0, 0.3f, -3};
	v[1] = (struct CV){0xff00ffff, 0, 1.5f, -3};
	v[2] = (struct CV){0xff00ff00, -0.3f, -0.3f, -3};
	v[3] = (struct CV){0xffff0000, -2, -1.2f, -3};
	v[4] = (struct CV){0xffff0000, 0.3f, -0.3f, -3};
	v[5] = (struct CV){0xffffffff, 2, -1.2f, -3};
	sceGuMorphWeight(0, 0.3f);
	sceGuMorphWeight(1, 0.7f);
	sceGuDrawArray(GU_TRIANGLES, GU_VERTICES(2) | GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_3D, 3, 0, v);
}

static void p4_skinning(void) {
	enum { SEG = 8 };
	struct WV *v = sceGuGetMemory((SEG + 1) * 2 * sizeof(struct WV));
	ScePspFMatrix4 b0, b1;
	int i;
	for (i = 0; i <= SEG; i++) {
		float t = (float)i / SEG, x = -2 + 4 * t;
		uint32_t c = 0xff000000 | ((uint32_t)(255 * t) << 16) | (uint32_t)(255 * (1 - t));
		v[2 * i] = (struct WV){{1 - t, t}, c, x, -0.3f, 0};
		v[2 * i + 1] = (struct WV){{1 - t, t}, c, x, 0.3f, 0};
	}
	m_ident(&b0);
	m_world(&b1, 0, 0, 0, 0, 0);
	// Bone 1 bends up by 45 degrees about z.
	b1.x.x = 0.7071f, b1.x.y = 0.7071f;
	b1.y.x = -0.7071f, b1.y.y = 0.7071f;
	sceGuBoneMatrix(0, &b0);
	sceGuBoneMatrix(1, &b1);
	set_world(0, 0, 0, -0.5f, -4);
	sceGuDrawArray(GU_TRIANGLE_STRIP, GU_WEIGHTS(2) | GU_WEIGHT_32BITF | GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_3D,
	               (SEG + 1) * 2, 0, v);
}

// A colour key: magenta texels are dropped.
static void p4_color_test(void) {
	sprite(0, 0, TILE_W, TILE_H / 2, 0xff008000);
	texture8888(tex_key, 16, 16);
	sceGuTexFunc(GU_TFX_REPLACE, GU_TCC_RGBA);
	sceGuEnable(GU_COLOR_TEST);
	sceGuColorFunc(GU_NOTEQUAL, 0xff00ff, 0xffffff);
	tsprite(16, 4, 144, 132, 0, 0, 16, 16);
}

// Render a dithered ramp into a 5650 target, then texture the tile with it.
static void p4_render_target(void) {
	static const ScePspIMatrix4 dither = {{-4, 0, -3, 1}, {2, -2, 3, -1}, {-3, 1, -4, 0}, {3, -1, 2, -2}};
	struct CV *v = sceGuGetMemory(4 * sizeof(struct CV));
	sceGuDrawBufferList(GU_PSM_5650, (void *)RT, 128);
	sceGuScissor(0, 0, 128, 64);
	v[0] = (struct CV){0xff000000, 0, 0, 0};
	v[1] = (struct CV){0xff3060ff, 128, 0, 0};
	v[2] = (struct CV){0xff000000, 0, 64, 0};
	v[3] = (struct CV){0xffff8030, 128, 64, 0};
	sceGuSetDither(&dither);
	sceGuEnable(GU_DITHER);
	sceGuDrawArray(GU_TRIANGLE_STRIP, GU_COLOR_8888 | GU_VERTEX_32BITF | GU_TRANSFORM_2D, 4, 0, v);
	sceGuDisable(GU_DITHER);
	sceGuDrawBufferList(GU_PSM_8888, draw_fb, BUF_W);
	sceGuScissor(tx0, ty0, TILE_W, TILE_H);
	sceGuTexSync();
	sceGuEnable(GU_TEXTURE_2D);
	sceGuTexMode(GU_PSM_5650, 0, 0, 0);
	sceGuTexImage(0, 128, 64, 128, (void *)((uint32_t)sceGeEdramGetAddr() + RT));
	tsprite(16, 4, 144, 132, 0, 0, 128, 64);
}

static void p4_copy(void) {
	void *fb = (void *)((uint32_t)sceGeEdramGetAddr() + (uint32_t)draw_fb);
	sceGuCopyImage(GU_PSM_8888, 0, 0, 32, 32, 32, copy_src, tx0 + 16, ty0 + 16, BUF_W, fb);
	sceGuCopyImage(GU_PSM_8888, 8, 8, 24, 24, 32, copy_src, tx0 + 64, ty0 + 40, BUF_W, fb);
	sceGuTexSync();
}

typedef void (*TileFn)(void);
static const TileFn pages[5][6] = {
    {p0_triangles, p0_strips, p0_lines, p0_sprites, p0_formats, p0_scissor},
    {p1_nearest, p1_bilinear, p1_16bit, p1_clut, p1_dxt, p1_texfunc},
    {p2_depth, p2_cube, p2_lighting, p2_fog, p2_perspective, p2_clip},
    {p3_stencil, p3_alpha_test, p3_logic, p3_mipmaps, p3_bezier, p3_spline},
    {p4_blend, p4_morph, p4_skinning, p4_color_test, p4_render_target, p4_copy},
};

// The drawn buffer, read back uncached: (x, y) in screen pixels.
static uint32_t pixel(int x, int y) {
	volatile uint32_t *fb = (volatile uint32_t *)(0x44000000 + (uint32_t)draw_fb);
	return fb[y * BUF_W + x];
}

// Exact readbacks, page by page (tile origin + offset).
static void checks(int page) {
	char name[48];
#define PX(t, x, y) pixel((t) % 3 * TILE_W + (x), (t) / 3 * TILE_H + (y))
#define CHECK_PX(t, x, y, want)                                                 \
	do {                                                                        \
		snprintf(name, sizeof name, "page %d tile %d (%d,%d)", page, t, x, y); \
		CHECK_EQ(name, PX(t, x, y) & 0xffffff, (want) & 0xffffff);              \
	} while (0)
	switch (page) {
	case 0:
		CHECK_PX(3, 20, 20, 0xff0000ff);   // the red sprite
		CHECK_PX(3, 140, 120, 0xffff0000); // the blue sprite
		CHECK_PX(3, 20, 90, 0xffffffff);   // the one-pixel sprite
		CHECK_PX(3, 21, 90, 0xff383838);   // and not its right neighbour
		CHECK_PX(5, 80, 68, 0xff00c0ff);   // inside the inner scissor
		CHECK_PX(5, 40, 40, 0xff808000);   // the colour-only clear
		CHECK_PX(5, 10, 10, 0xff484848);   // outside both
		break;
	case 1:
		CHECK_PX(0, 8, 8, 0xff2040c0);     // checker texel (0, 0)
		CHECK_PX(0, 24, 8, 0xffffffff);    // texel (4, 0)
		break;
	case 3:
		CHECK("page 3 tile 0 stencil inside", (PX(0, 80, 68) & 0xffffff) != 0x202020);
		CHECK_PX(0, 2, 2, 0xff202020);     // outside: the background
		CHECK_PX(2, 4, 8, 0xff3080f0);     // XOR tile: first sprite alone
		CHECK_PX(2, 30, 30, 0xff3080f0 ^ 0xff00ff55);
		CHECK_PX(2, 80, 30, 0xff3080f0 & 0xff00ff55);
		CHECK_PX(2, 130, 30, 0xff3080f0 | 0xff00ff55);
		break;
	case 4:
		CHECK_PX(5, 16, 16, copy_src[0]);
		CHECK_PX(5, 47, 47, copy_src[31 * 32 + 31]);
		CHECK_PX(5, 64, 40, copy_src[8 * 32 + 8]);
		break;
	}
}

int main(void) {
	int p, t, i;
	make_textures();
	sceGuInit();
	sceGuStart(GU_DIRECT, list);
	sceGuDrawBuffer(GU_PSM_8888, (void *)FB0, BUF_W);
	sceGuDispBuffer(SCR_W, SCR_H, (void *)FB1, BUF_W);
	sceGuDepthBuffer((void *)ZB, BUF_W);
	sceGuOffset(2048 - SCR_W / 2, 2048 - SCR_H / 2);
	sceGuViewport(2048, 2048, SCR_W, SCR_H);
	sceGuDepthRange(65535, 0);
	sceGuEnable(GU_SCISSOR_TEST);
	sceGuEnable(GU_CLIP_PLANES);
	sceGuFinish();
	sceGuSync(GU_SYNC_FINISH, GU_SYNC_WHAT_DONE);
	sceDisplayWaitVblankStart();
	sceGuDisplay(GU_TRUE);

	for (p = 0; p < 5; p++) {
		sceGuStart(GU_DIRECT, list);
		for (t = 0; t < 6; t++) {
			tile(t);
			pages[p][t]();
		}
		sceGuFinish();
		sceGuSync(GU_SYNC_FINISH, GU_SYNC_WHAT_DONE);
		checks(p);
		sceDisplayWaitVblankStart();
		draw_fb = sceGuSwapBuffers();
		printf("gu: page %d shown\n", p);
		for (i = 0; i < 6; i++)
			sceDisplayWaitVblankStart();
	}
	kq_done("gu");
	return 0;
}
