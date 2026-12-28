# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
BUILD ?= build
ifneq ($(words $(BUILD)),1)
$(error BUILD must be one path without spaces)
endif
PYTHON ?= python3
TESTS := tests
CC ?= cc
PKG_CONFIG ?= pkg-config
WITH_USB ?= 1
CPPFLAGS += -Iinclude -D_POSIX_C_SOURCE=200809L -D_DARWIN_C_SOURCE -D_DEFAULT_SOURCE
CFLAGS ?= -O2 -g
CFLAGS += -std=c17 -Wall -Wextra -Werror -Wpedantic -fPIC -pthread -MMD -MP
LDLIBS += -pthread
SOURCES = asm24/bridge.c pcie/config.c usb/libusb.c sram/window.c dwdma/edma.c
ifeq ($(WITH_USB),1)
CPPFLAGS += -DXB_HAVE_LIBUSB $(shell $(PKG_CONFIG) --cflags libusb-1.0)
LDLIBS += $(shell $(PKG_CONFIG) --libs libusb-1.0)
endif
ifeq ($(shell uname),Darwin)
SHARED = -dynamiclib
LIB = $(BUILD)/libxbridge.dylib
else
SHARED = -shared
LIB = $(BUILD)/libxbridge.so
endif
OBJECTS = $(SOURCES:%.c=$(BUILD)/%.o)
.PHONY: all test clean
all: $(LIB)
$(BUILD)/%.o: %.c include/xbridge.h include/internal.h
	@mkdir -p $(@D)
	$(CC) $(CPPFLAGS) $(CFLAGS) -c $< -o $@
$(LIB): $(OBJECTS)
	$(CC) $(SHARED) $(LDFLAGS) $^ $(LDLIBS) -o $@
test: all
	for d in $(TESTS); do \
	  PYTHONDONTWRITEBYTECODE=1 XBRIDGE_LIBRARY=$(LIB) $(PYTHON) -m unittest discover -s $$d -v || exit 1; done
clean:
	rm -rf $(LIB) $(OBJECTS) $(OBJECTS:.o=.d)
-include $(OBJECTS:.o=.d)
