# SPDX-License-Identifier: Apache-2.0
SHELL := /bin/bash
.DEFAULT_GOAL := all
D3_ROOT := $(abspath ../../3dos)
SDK := $(D3_ROOT)/build/sdk
DEVKITARM ?= /opt/devkitpro/devkitARM
CROSS ?= $(DEVKITARM)/bin/arm-none-eabi-
TARGET := armv6-none-eabihf
APP := build/$(if $(filter 1,$(REPLAY)),replay,wemu)
export TMPDIR := $(abspath ../tmp)
export CARGO_TARGET_DIR := $(abspath target)
export RUSTFLAGS := -Ctarget-cpu=mpcore -Cpanic=abort --remap-path-prefix=$(abspath ..)=wemu --remap-path-prefix=$(D3_ROOT)=3dos
CARGO := cargo +nightly
FLAGS := $(CARGO_FLAGS) --release --target $(TARGET) -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem
CC_FLAGS := -mcpu=mpcore -marm -mfloat-abi=hard -mfpu=vfp -nostdlib -Wl,-z,noexecstack,--gc-sections
.PHONY: all check sdk rust run replay
all: $(APP).3dox

# Keep the deterministic local test binary separate from the live player.
replay:
	test -r "$(JOURNAL)" && test "$(LIMIT)" -gt 0
	WEMU_REPLAY="$$(cat "$(JOURNAL)")" WEMU_LIMIT="$(LIMIT)" \
	    $(MAKE) REPLAY=1 CARGO_FLAGS="--features replay" all

check:
	mkdir -p ../tmp
	$(CARGO) check $(FLAGS)
sdk:
	$(MAKE) -C $(D3_ROOT) build/sdk/lib/crt0-debug.o build/sdk/lib/3dos.ld build/sdk-ff.o build/sdk-menu.o
rust:
	mkdir -p ../tmp
	# 3DOS enables ARMv6 unaligned scalar accesses in normal guest RAM.
	# Only the player crate needs this override. Keep the SDK defaults.
	$(CARGO) rustc $(FLAGS) --lib -- -Ctarget-feature=-strict-align
$(APP).elf: sdk rust
	mkdir -p build
	$(CROSS)gcc $(CC_FLAGS) -Wl,-T$(SDK)/lib/3dos.ld,-Map,$(APP).map \
	    $(SDK)/lib/crt0-debug.o -Wl,--start-group $(CARGO_TARGET_DIR)/$(TARGET)/release/libwemu.a \
	    $(D3_ROOT)/build/sdk-ff.o $(D3_ROOT)/build/sdk-menu.o -lgcc -Wl,--end-group -o $@
$(APP).3dox: $(APP).elf wemu.icon
	$(CROSS)objcopy -O binary $< $(APP).bin
	python3 $(D3_ROOT)/3ds/tools/d3ox.py pack $(APP).bin $@ --bss-from-elf $< --icon wemu.icon
run: all
	python3 $(D3_ROOT)/3ds/tools/d3ox.py reload $(APP).3dox
