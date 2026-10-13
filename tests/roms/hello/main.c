// hello (MIT): Kumquat's "hello world", and the app golden the Android and iOS CIs bundle.
// Prints through newlib's printf (sceIoWrite on stdout), then paints the screen Paper with a
// line of text in Ink straight into VRAM and shows it with sceDisplaySetFrameBuf. Uses no GE
// (that is M3), so the picture checks the display path only. Then it waits on vblank forever, so
// the picture stays up for the frame golden.
#include <pspkernel.h>
#include <pspdisplay.h>
#include <pspge.h>
#include <stdint.h>
#include <stdio.h>
#include "kq.h"

PSP_MODULE_INFO("kq_hello", 0, 1, 0);
PSP_MAIN_THREAD_ATTR(THREAD_ATTR_USER);

// Paper F4EFE3 and Ink 1A1A1A as ABGR8888.
#define PAPER 0xFFE3EFF4u
#define INK 0xFF1A1A1Au

// An 8x8 font for the glyphs used, one byte per row, bit 7 = leftmost pixel.
static const struct {
	char c;
	uint8_t rows[8];
} font[] = {
	{'H', {0x66, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x66, 0x00}},
	{'E', {0x7E, 0x60, 0x60, 0x7C, 0x60, 0x60, 0x7E, 0x00}},
	{'L', {0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x7E, 0x00}},
	{'O', {0x3C, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00}},
	{',', {0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x30}},
	{'K', {0x66, 0x6C, 0x78, 0x70, 0x78, 0x6C, 0x66, 0x00}},
	{'U', {0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00}},
	{'M', {0x63, 0x77, 0x7F, 0x6B, 0x63, 0x63, 0x63, 0x00}},
	{'Q', {0x3C, 0x66, 0x66, 0x66, 0x6A, 0x6C, 0x36, 0x00}},
	{'A', {0x18, 0x3C, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x00}},
	{'T', {0x7E, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x00}},
	{' ', {0, 0, 0, 0, 0, 0, 0, 0}},
};

static const uint8_t *glyph(char c) {
	for (unsigned i = 0; i < sizeof(font) / sizeof(font[0]); i++)
		if (font[i].c == c) return font[i].rows;
	return font[sizeof(font) / sizeof(font[0]) - 1].rows;
}

#define SCALE 3
#define STRIDE 512

static void paint(uint32_t *fb) {
	static const char text[] = "HELLO, KUMQUAT";
	const int w = (sizeof(text) - 1) * 8 * SCALE, h = 8 * SCALE;
	const int x0 = (480 - w) / 2, y0 = (272 - h) / 2;
	for (int y = 0; y < 272; y++)
		for (int x = 0; x < STRIDE; x++) fb[y * STRIDE + x] = PAPER;
	for (int i = 0; text[i]; i++) {
		const uint8_t *g = glyph(text[i]);
		for (int y = 0; y < h; y++)
			for (int x = 0; x < 8 * SCALE; x++)
				if (g[y / SCALE] & (0x80 >> (x / SCALE))) fb[(y0 + y) * STRIDE + x0 + i * 8 * SCALE + x] = INK;
	}
}

int main(int argc, char *argv[]) {
	printf("hello from kumquat\n");
	CHECK("argc >= 1", argc >= 1);
	CHECK("thread id is positive", sceKernelGetThreadId() > 0);

	uint32_t *fb = (uint32_t *)(0x40000000 | (uint32_t)sceGeEdramGetAddr());
	paint(fb);
	sceKernelDcacheWritebackAll();
	CHECK_EQ("sceDisplaySetMode", sceDisplaySetMode(0, 480, 272), 0);
	CHECK_EQ("sceDisplaySetFrameBuf", sceDisplaySetFrameBuf(fb, STRIDE, PSP_DISPLAY_PIXEL_FORMAT_8888, PSP_DISPLAY_SETBUF_NEXTFRAME), 0);
	sceDisplayWaitVblankStart();
	kq_done("hello");
	for (;;) sceDisplayWaitVblankStart();
	return 0;
}
