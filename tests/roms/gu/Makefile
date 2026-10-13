TARGET = gu
OBJS = main.o ../common/kq.o
LIBS = -lpspgu -lpspge -lm
INCDIR = ../common
CFLAGS = -O2 -G0 -Wall
BUILD_PRX = 1
EXTRA_TARGETS = EBOOT.PBP
PSP_EBOOT_TITLE = Kumquat gu

PSPSDK = $(shell psp-config --pspsdk-path)
include $(PSPSDK)/lib/build.mak
