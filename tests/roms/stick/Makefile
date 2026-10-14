TARGET = stick
OBJS = main.o ../common/kq.o
LIBS = -lpsputility
INCDIR = ../common
CFLAGS = -O2 -G0 -Wall
BUILD_PRX = 1
PSP_FW_VERSION = 600
EXTRA_TARGETS = EBOOT.PBP
PSP_EBOOT_TITLE = Kumquat stick

PSPSDK = $(shell psp-config --pspsdk-path)
include $(PSPSDK)/lib/build.mak
