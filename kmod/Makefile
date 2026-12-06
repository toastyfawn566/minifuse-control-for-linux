obj-m += minifuse_cmd.o

KDIR ?= /lib/modules/$(shell uname -r)/build
PWD := $(shell pwd)
# This CachyOS kernel is built with clang. GCC rejects its module flags.
LLVM ?= 1
CC ?= clang

all:
	$(MAKE) -C $(KDIR) M=$(PWD) CC=$(CC) LLVM=$(LLVM) modules

clean:
	$(MAKE) -C $(KDIR) M=$(PWD) clean
