TARGET = cpu
OBJS = main.o branches.o ../common/kq.o
INCDIR = ../common
CFLAGS = -O2 -G0 -Wall
BUILD_PRX = 1
EXTRA_TARGETS = EBOOT.PBP
PSP_EBOOT_TITLE = Kumquat cpu

PSPSDK = $(shell psp-config --pspsdk-path)
include $(PSPSDK)/lib/build.mak
