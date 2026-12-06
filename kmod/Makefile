ifneq ($(KERNELRELEASE),)
obj-m := minifuse_cmd.o
else
KDIR ?= /lib/modules/$(shell uname -r)/build
PWD := $(shell pwd)

# A clang-built kernel rejects gcc for out-of-tree modules.
# auto.conf may or may not quote the compiler text.
KERNEL_CC := $(shell sed -n 's/^CONFIG_CC_VERSION_TEXT=//p' $(KDIR)/include/config/auto.conf 2>/dev/null | tr -d '"')
ifeq ($(strip $(KERNEL_CC)),)
KERNEL_CC := $(shell cat /proc/version 2>/dev/null)
endif
ifneq ($(findstring clang,$(KERNEL_CC)),)
LLVM ?= 1
export LLVM
endif

all:
	$(MAKE) -C $(KDIR) M=$(PWD) $(if $(LLVM),LLVM=$(LLVM)) modules

clean:
	$(MAKE) -C $(KDIR) M=$(PWD) $(if $(LLVM),LLVM=$(LLVM)) clean
endif
