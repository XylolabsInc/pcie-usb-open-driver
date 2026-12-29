# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
# The library for C and Python programs.  Rust programs use the crates and don't need it.
BUILD ?= build
ifneq ($(words $(BUILD)),1)
$(error BUILD must be one path without spaces)
endif
CARGO ?= cargo
WITH_USB ?= 1
FEATURES = $(if $(filter 1,$(WITH_USB)),,--no-default-features)
END = $(if $(filter Darwin,$(shell uname)),dylib,so)
LIB = $(BUILD)/libxbridge.$(END)
.PHONY: all test clean
all:
	$(CARGO) build --release --locked -p xbridge-capi $(FEATURES) --target-dir $(BUILD)/cargo
	cp $(BUILD)/cargo/release/libxbridge_c.$(END) $(LIB)
test:
	BUILD=$(BUILD) WITH_USB=$(WITH_USB) CARGO=$(CARGO) ci/test.sh
clean:
	rm -rf $(LIB) $(BUILD)/cargo
