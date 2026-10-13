// kernel (MIT): the HLE kernel as a game sees it. Threads and the scheduler, semaphores, event
// flags, the lightweight mutex, delays, sleep and wakeup, callbacks, vblank, a vblank
// sub-interrupt handler, and the GE's list queue drawing into VRAM. Every expected value comes
// from the pspsdk headers' description of the call (pspthreadman.h, pspintrman.h, pspge.h,
// pspkerror.h) or from the uofw-documented error numbers where the headers have none.
#include <pspkernel.h>
#include <pspdisplay.h>
#include <pspge.h>
#include <pspintrman.h>
#include <stdint.h>
#include <string.h>
#include "kq.h"

PSP_MODULE_INFO("kq_kernel", 0, 1, 0);
// The main thread's priority: 0x20. Workers at 0x10 preempt it, workers at 0x30 do not.
PSP_MAIN_THREAD_ATTR(THREAD_ATTR_USER);

#define HIGH 0x10
#define LOW 0x30
// SCE_KERNEL_ERROR_LWMUTEX_LOCKED (uofw errors.h; pspkerror.h lacks the LwMutex errors).
#define LWMUTEX_LOCKED 0x800201CB

static volatile int order[8], norder;
static volatile int seen_arg;
static SceUID g_sema, g_evf;
static volatile uint32_t evf_out;
static volatile int sema_done, evf_done;
static SceLwMutexWorkarea g_lw;
static volatile int lw_result;

static void mark(int v) { order[norder++] = v; }

static int t_mark(SceSize args, void *argp) {
	seen_arg = args == 4 ? *(int *)argp : -1;
	mark(*(int *)argp);
	return 77;
}

static int t_sema(SceSize args, void *argp) {
	sceKernelWaitSema(g_sema, 1, NULL);
	sema_done = 1;
	return 0;
}

static int t_evf(SceSize args, void *argp) {
	u32 out = 0;
	sceKernelWaitEventFlag(g_evf, 0x5, PSP_EVENT_WAITAND | PSP_EVENT_WAITCLEAR, &out, NULL);
	evf_out = out;
	evf_done = 1;
	return 0;
}

static int t_trylock(SceSize args, void *argp) {
	lw_result = sceKernelTryLockLwMutex(&g_lw, 1);
	if (lw_result == 0) sceKernelUnlockLwMutex(&g_lw, 1);
	return 0;
}

static SceUID start(const char *name, SceKernelThreadEntry f, int prio, int arg) {
	SceUID t = sceKernelCreateThread(name, f, prio, 0x4000, 0, NULL);
	sceKernelStartThread(t, sizeof(arg), &arg);
	return t;
}

static void threads(void) {
	norder = 0;
	SceUID hi = start("hi", t_mark, HIGH, 1);
	CHECK_EQ("higher priority runs before StartThread returns", norder, 1);
	CHECK_EQ("thread argument copied", seen_arg, 1);
	SceUID lo = start("lo", t_mark, LOW, 2);
	CHECK_EQ("lower priority waits", norder, 1);
	CHECK_EQ("WaitThreadEnd returns the exit status", sceKernelWaitThreadEnd(lo, NULL), 77);
	CHECK_EQ("lower priority ran while main waited", order[1], 2);
	CHECK_EQ("GetThreadExitStatus", sceKernelGetThreadExitStatus(hi), 77);
	sceKernelDeleteThread(hi);
	sceKernelDeleteThread(lo);
}

static void semas(void) {
	g_sema = sceKernelCreateSema("s", 0, 0, 2, NULL);
	CHECK("CreateSema", g_sema > 0);
	CHECK_EQ("PollSema on zero", sceKernelPollSema(g_sema, 1), SCE_KERNEL_ERROR_SEMA_ZERO);
	CHECK_EQ("SignalSema past max", sceKernelSignalSema(g_sema, 3), SCE_KERNEL_ERROR_SEMA_OVF);
	SceUInt timeout = 1000;
	CHECK_EQ("WaitSema times out", sceKernelWaitSema(g_sema, 1, &timeout), SCE_KERNEL_ERROR_WAIT_TIMEOUT);
	CHECK_EQ("timeout left is 0", timeout, 0);
	sema_done = 0;
	SceUID t = start("sw", t_sema, HIGH, 0);
	CHECK_EQ("waiter blocked", sema_done, 0);
	CHECK_EQ("SignalSema", sceKernelSignalSema(g_sema, 2), 0);
	CHECK_EQ("higher-priority waiter ran at once", sema_done, 1);
	SceKernelSemaInfo info;
	info.size = sizeof(info);
	sceKernelReferSemaStatus(g_sema, &info);
	CHECK_EQ("count after one taken", info.currentCount, 1);
	CHECK_EQ("max count", info.maxCount, 2);
	CHECK_EQ("PollSema takes one", sceKernelPollSema(g_sema, 1), 0);
	sceKernelWaitThreadEnd(t, NULL);
	sceKernelDeleteThread(t);
	CHECK_EQ("DeleteSema", sceKernelDeleteSema(g_sema), 0);
}

static void event_flags(void) {
	g_evf = sceKernelCreateEventFlag("e", PSP_EVENT_WAITMULTIPLE, 0x10, NULL);
	CHECK("CreateEventFlag", g_evf > 0);
	u32 out = 0;
	CHECK_EQ("PollEventFlag AND not met", sceKernelPollEventFlag(g_evf, 0x11, PSP_EVENT_WAITAND, &out), SCE_KERNEL_ERROR_EVF_COND);
	CHECK_EQ("PollEventFlag OR met", sceKernelPollEventFlag(g_evf, 0x11, PSP_EVENT_WAITOR, &out), 0);
	CHECK_EQ("out pattern", out, 0x10);
	evf_done = 0;
	SceUID t = start("ew", t_evf, HIGH, 0);
	sceKernelSetEventFlag(g_evf, 0x1);
	CHECK_EQ("half the AND: still waiting", evf_done, 0);
	sceKernelSetEventFlag(g_evf, 0x4);
	CHECK_EQ("AND met: waiter ran", evf_done, 1);
	CHECK_EQ("waiter's out pattern", evf_out, 0x15);
	CHECK_EQ("WAITCLEAR cleared the bits waited for", sceKernelPollEventFlag(g_evf, 0x15, PSP_EVENT_WAITOR, &out), 0);
	CHECK_EQ("only 0x10 left", out, 0x10);
	sceKernelSetEventFlag(g_evf, 0x3);
	sceKernelClearEventFlag(g_evf, 0x11); // ANDs: keeps only the bits given
	CHECK_EQ("ClearEventFlag keeps the bits given", sceKernelPollEventFlag(g_evf, 0x11, PSP_EVENT_WAITAND, &out), 0);
	CHECK_EQ("and clears the rest", sceKernelPollEventFlag(g_evf, 0x2, PSP_EVENT_WAITOR, &out), SCE_KERNEL_ERROR_EVF_COND);
	sceKernelWaitThreadEnd(t, NULL);
	sceKernelDeleteThread(t);
	CHECK_EQ("DeleteEventFlag", sceKernelDeleteEventFlag(g_evf), 0);
}

static void lwmutex(void) {
	CHECK_EQ("CreateLwMutex", sceKernelCreateLwMutex(&g_lw, "lw", PSP_LW_MUTEX_ATTR_RECURSIVE, 0, NULL), 0);
	CHECK_EQ("LockLwMutex", sceKernelLockLwMutex(&g_lw, 1, NULL), 0);
	CHECK_EQ("recursive lock", sceKernelLockLwMutex(&g_lw, 1, NULL), 0);
	sceKernelUnlockLwMutex(&g_lw, 1);
	SceUID t = start("lt", t_trylock, HIGH, 0);
	CHECK_EQ("TryLock by another thread while held", lw_result, LWMUTEX_LOCKED);
	sceKernelWaitThreadEnd(t, NULL);
	sceKernelDeleteThread(t);
	sceKernelUnlockLwMutex(&g_lw, 1);
	t = start("lt", t_trylock, HIGH, 0);
	CHECK_EQ("TryLock after the last unlock", lw_result, 0);
	sceKernelWaitThreadEnd(t, NULL);
	sceKernelDeleteThread(t);
	CHECK_EQ("DeleteLwMutex", sceKernelDeleteLwMutex(&g_lw), 0);
}

static void time_and_sleep(void) {
	SceInt64 t0 = sceKernelGetSystemTimeWide();
	sceKernelDelayThread(5000);
	SceInt64 dt = sceKernelGetSystemTimeWide() - t0;
	CHECK("DelayThread(5000) waits at least 5 ms", dt >= 5000);
	CHECK("and not much longer", dt < 6000);
	sceKernelWakeupThread(sceKernelGetThreadId());
	CHECK_EQ("a wakeup counted before SleepThread ends it at once", sceKernelSleepThread(), 0);
}

static volatile int cb_count, cb_arg, cb_common;

static int callback(int count, int arg, void *common) {
	cb_count = count;
	cb_arg = arg;
	cb_common = (int)common;
	return 0;
}

static void callbacks(void) {
	SceUID cb = sceKernelCreateCallback("cb", callback, (void *)0x1234);
	CHECK("CreateCallback", cb > 0);
	CHECK_EQ("not run before a check", sceKernelCheckCallback(), 0);
	sceKernelNotifyCallback(cb, 5);
	sceKernelNotifyCallback(cb, 6);
	CHECK_EQ("GetCallbackCount", sceKernelGetCallbackCount(cb), 2);
	CHECK_EQ("CheckCallback runs it", sceKernelCheckCallback(), 1);
	CHECK_EQ("notify count", cb_count, 2);
	CHECK_EQ("the last notify argument", cb_arg, 6);
	CHECK_EQ("common argument", cb_common, 0x1234);
	CHECK_EQ("count reset", sceKernelGetCallbackCount(cb), 0);
	CHECK_EQ("DeleteCallback", sceKernelDeleteCallback(cb), 0);
}

static volatile int vblank_ticks;
static volatile int vblank_arg;

static int vblank_handler(int sub, void *arg) {
	vblank_ticks++;
	vblank_arg = (int)arg;
	return -1;
}

static void vblank(void) {
	int v0 = sceDisplayGetVcount();
	sceDisplayWaitVblankStart();
	CHECK_EQ("WaitVblankStart: one vblank", sceDisplayGetVcount() - v0, 1);
	CHECK_EQ("RegisterSubIntrHandler", sceKernelRegisterSubIntrHandler(PSP_VBLANK_INT, 0, vblank_handler, (void *)0x77), 0);
	CHECK_EQ("EnableSubIntr", sceKernelEnableSubIntr(PSP_VBLANK_INT, 0), 0);
	vblank_ticks = 0;
	for (int i = 0; i < 3; i++) sceDisplayWaitVblankStart();
	CHECK_EQ("the handler ran once a vblank", vblank_ticks, 3);
	CHECK_EQ("handler argument", vblank_arg, 0x77);
	sceKernelDisableSubIntr(PSP_VBLANK_INT, 0);
	vblank_ticks = 0;
	sceDisplayWaitVblankStart();
	CHECK_EQ("disabled: not run", vblank_ticks, 0);
	CHECK_EQ("ReleaseSubIntrHandler", sceKernelReleaseSubIntrHandler(PSP_VBLANK_INT, 0), 0);
}

// GE: a list that sets a 480x272 8888 framebuffer at the start of VRAM, clears it, and draws a
// flat red sprite, then FINISH. Commands as numbered in pspsdk's guInternal.h.
#define CMD(c, a) (((uint32_t)(c) << 24) | ((uint32_t)(a) & 0xFFFFFF))
static uint32_t ge_list[64] __attribute__((aligned(16)));
static struct {
	uint32_t color;
	int16_t x, y, z, pad;
} sprite_verts[4] __attribute__((aligned(16)));
static volatile int ge_finished, ge_finish_arg;

static void ge_finish(int id, void *arg) {
	ge_finished++;
	ge_finish_arg = (int)arg;
}

static void ge(void) {
	// Clear to opaque blue (0xFFFF0000 ABGR: the stencil bits are the alpha) over the whole screen, then a red 16x8 sprite at (8, 4).
	sprite_verts[0] = (typeof(sprite_verts[0])){0xFFFF0000, 0, 0, 0, 0};
	sprite_verts[1] = (typeof(sprite_verts[0])){0xFFFF0000, 480, 272, 0, 0};
	sprite_verts[2] = (typeof(sprite_verts[0])){0xFF0000FF, 8, 4, 0, 0};
	sprite_verts[3] = (typeof(sprite_verts[0])){0xFF0000FF, 24, 12, 0, 0};
	uint32_t v = (uint32_t)sprite_verts;
	int n = 0;
	ge_list[n++] = CMD(0x9C, 0);                              // FRAME_BUF_PTR: VRAM + 0
	ge_list[n++] = CMD(0x9D, 512);                            // FRAME_BUF_WIDTH
	ge_list[n++] = CMD(0xD2, 3);                              // FRAMEBUF_PIX_FORMAT: 8888
	ge_list[n++] = CMD(0xD4, 0);                              // SCISSOR1
	ge_list[n++] = CMD(0xD5, (271 << 10) | 479);              // SCISSOR2
	ge_list[n++] = CMD(0x12, (7 << 2) | (2 << 7) | (1 << 23)); // VERTEX_TYPE: 8888, s16, through
	ge_list[n++] = CMD(0xD3, (3 << 8) | 1);                   // CLEAR_MODE: colour and stencil (alpha)
	ge_list[n++] = CMD(0x10, (v >> 8) & 0xF0000);             // BASE
	ge_list[n++] = CMD(0x01, v);                              // VADDR
	ge_list[n++] = CMD(0x04, (6 << 16) | 2);                  // PRIM: sprites, 2 vertices
	ge_list[n++] = CMD(0xD3, 0);                              // CLEAR_MODE off
	ge_list[n++] = CMD(0x04, (6 << 16) | 2);                  // the next 2 vertices
	ge_list[n++] = CMD(0x0F, 0);                              // FINISH
	ge_list[n++] = CMD(0x0C, 0);                              // END
	sceKernelDcacheWritebackAll();

	PspGeCallbackData cb = {NULL, NULL, ge_finish, (void *)0x55};
	int cbid = sceGeSetCallback(&cb);
	CHECK("SetCallback", cbid >= 0);
	ge_finished = 0;
	int id = sceGeListEnQueue(ge_list, NULL, cbid, NULL);
	CHECK("ListEnQueue", id > 0);
	CHECK_EQ("DrawSync", sceGeDrawSync(0), 0);
	CHECK_EQ("finish callback ran once", ge_finished, 1);
	CHECK_EQ("finish callback argument", ge_finish_arg, 0x55);
	volatile uint32_t *fb = (volatile uint32_t *)(0x44000000);
	CHECK_EQ("cleared pixel", fb[0], 0xFFFF0000);
	CHECK_EQ("sprite top-left pixel", fb[4 * 512 + 8], 0xFF0000FF);
	CHECK_EQ("sprite last pixel", fb[11 * 512 + 23], 0xFF0000FF);
	CHECK_EQ("right of the sprite: x1 is exclusive", fb[4 * 512 + 24], 0xFFFF0000);
	CHECK_EQ("below the sprite: y1 is exclusive", fb[12 * 512 + 8], 0xFFFF0000);
	CHECK_EQ("UnsetCallback", sceGeUnsetCallback(cbid), 0);
}

int main(void) {
	threads();
	semas();
	event_flags();
	lwmutex();
	time_and_sleep();
	callbacks();
	vblank();
	ge();
	kq_done("kernel");
	sceKernelExitGame();
	return 0;
}
