// Kumquat stick test (MIT): the memory stick as a game uses it. Needs a stick (an empty folder):
// files written and read back by another case, the PSP's error for a non-empty rmdir, the free
// space query, and a save made and loaded through sceUtilitySavedata.
#include <pspkernel.h>
#include <pspdisplay.h>
#include <pspiofilemgr.h>
#include <psputility.h>
#include <stdio.h>
#include <string.h>
#include "kq.h"

PSP_MODULE_INFO("kqstick", 0, 1, 0);
PSP_MAIN_THREAD_ATTR(THREAD_ATTR_USER);

static const char DATA[] = "kumquat stick data";

// One utility request run to its end; returns the dialog's result.
static int savedata(SceUtilitySavedataParam *p)
{
	int r = sceUtilitySavedataInitStart(p);
	if (r < 0)
		return r;
	for (int i = 0; i < 600; i++) {
		int st = sceUtilitySavedataGetStatus();
		if (st == 2)
			sceUtilitySavedataUpdate(1);
		else if (st == 3)
			sceUtilitySavedataShutdownStart();
		else if (st == 0 || st == 4)
			break;
		sceDisplayWaitVblankStart();
	}
	return p->base.result;
}

static void request(SceUtilitySavedataParam *p, int mode, void *buf, int size)
{
	memset(p, 0, sizeof *p);
	p->base.size = sizeof *p;
	p->base.language = PSP_SYSTEMPARAM_LANGUAGE_ENGLISH;
	p->base.buttonSwap = PSP_UTILITY_ACCEPT_CROSS;
	p->base.graphicsThread = 0x11;
	p->base.accessThread = 0x13;
	p->base.fontThread = 0x12;
	p->base.soundThread = 0x10;
	p->mode = mode;
	strcpy(p->gameName, "KQST00001");
	strcpy(p->saveName, "SLOT0");
	strcpy(p->fileName, "DATA.BIN");
	p->dataBuf = buf;
	p->dataBufSize = size;
	p->dataSize = sizeof DATA;
	strcpy(p->sfoParam.title, "Kumquat stick");
	strcpy(p->sfoParam.savedataTitle, "Slot 0");
	strcpy(p->sfoParam.detail, "A save made by the stick test");
}

int main(void)
{
	char buf[64];
	printf("stick test\n");

	// Directories and a file, then the same file by another case (the stick is FAT).
	sceIoMkdir("ms0:/KQTEST", 0777);
	SceUID fd = sceIoOpen("ms0:/KQTEST/DATA.BIN", PSP_O_WRONLY | PSP_O_CREAT | PSP_O_TRUNC, 0777);
	CHECK("open for writing", fd >= 0);
	CHECK_EQ("write", sceIoWrite(fd, DATA, sizeof DATA), sizeof DATA);
	CHECK_EQ("close", sceIoClose(fd), 0);
	fd = sceIoOpen("ms0:/kqtest/data.bin", PSP_O_RDONLY, 0);
	CHECK("open by another case", fd >= 0);
	memset(buf, 0, sizeof buf);
	CHECK_EQ("read back", sceIoRead(fd, buf, sizeof buf), sizeof DATA);
	CHECK("same bytes", memcmp(buf, DATA, sizeof DATA) == 0);
	sceIoClose(fd);
	SceIoStat st;
	CHECK_EQ("getstat", sceIoGetstat("MS0:/KqTest/Data.Bin", &st), 0);
	CHECK_EQ("stat size", (uint32_t)st.st_size, sizeof DATA);

	// The PSP's own error numbers, whatever the host.
	CHECK_EQ("rmdir not empty", sceIoRmdir("ms0:/KQTEST"), 0x8001005A);
	CHECK_EQ("open missing", sceIoOpen("ms0:/KQTEST/NONE.BIN", PSP_O_RDONLY, 0), 0x80010002);
	CHECK_EQ("mkdir existing", sceIoMkdir("ms0:/kqtest", 0777), 0x80010011);
	CHECK_EQ("remove", sceIoRemove("ms0:/KQTEST/DATA.BIN"), 0);
	CHECK_EQ("rmdir", sceIoRmdir("ms0:/KQTEST"), 0);

	// Free space: {max clusters, free clusters, max sectors, sector size, sectors per cluster}.
	uint32_t info[5] = {0};
	void *pinfo = info;
	CHECK_EQ("devctl free space", sceIoDevctl("ms0:", 0x02425818, &pinfo, sizeof pinfo, NULL, 0), 0);
	uint64_t free_bytes = (uint64_t)info[1] * info[3] * info[4];
	CHECK("some space free", free_bytes > 0);
	CHECK("at most 1 GiB free", free_bytes <= (1ull << 30));

	// A save through the utility, then a load into a cleared buffer.
	static SceUtilitySavedataParam p;
	static char save[64], load[64];
	memcpy(save, DATA, sizeof DATA);
	request(&p, PSP_UTILITY_SAVEDATA_AUTOSAVE, save, sizeof save);
	CHECK_EQ("savedata save", savedata(&p), 0);
	request(&p, PSP_UTILITY_SAVEDATA_AUTOLOAD, load, sizeof load);
	CHECK_EQ("savedata load", savedata(&p), 0);
	CHECK("loaded bytes", memcmp(load, DATA, sizeof DATA) == 0);
	CHECK_EQ("loaded size", p.dataSize, sizeof DATA);
	CHECK_EQ("save on the stick", sceIoGetstat("ms0:/PSP/SAVEDATA/KQST00001SLOT0/PARAM.SFO", &st), 0);

	kq_done("stick");
	sceKernelExitGame();
	return 0;
}
