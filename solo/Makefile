# Recodeing's native C++20 agent, as one program with no dependencies to install.
#   make               build/recode-solo: optimised, stripped
#   make test          unit tests, then the end-to-end tests against a scripted model server
#   make test SAN=address,undefined
#   make bench         the measurements in docs/SOLO.md, on this machine
#   make macos-arm64 ZIG=/path/to/zig   cross-compile, to check the macOS build from Linux
# The C and C++ below ../native and ../engine is the same code the Rust product links.

CXX ?= c++
CC ?= cc
PYTHON ?= python3
BUILD := build
UNAME := $(shell uname -s)
ifdef MACOS
UNAME := Darwin
endif

WARN := -Wall -Wextra
ifdef WERROR
WARN += -Werror
endif
# gcc wants to be told how many jobs; clang decides for itself.
LTO ?= $(if $(findstring Free Software,$(shell $(CXX) --version 2>/dev/null)),-flto=auto,-flto)
INCLUDES := -Isrc -I../native/include -I../engine/include -I../engine/src -I../native/src
SIZE := -Os -ffunction-sections -fdata-sections -fno-asynchronous-unwind-tables -fvisibility=hidden
ifdef SAN
SIZE := -O1 -g -fsanitize=$(SAN) -fno-omit-frame-pointer
BUILD := build/san
else
SIZE += $(LTO)
endif
# Solo's own code throws nothing. The engine catches at its C boundary, so it keeps exceptions.
VERSION := $(shell sed -n "s/^version = \"\(.*\)\"/\1/p" ../Cargo.toml | head -1)
SOLO_FLAGS := -DSOLO_VERSION=\"$(VERSION)\" -std=c++20 $(SIZE) $(WARN) -fno-exceptions -fno-rtti $(INCLUDES)
ENGINE_FLAGS := -std=c++20 $(SIZE) $(WARN) -fno-rtti $(INCLUDES)
C_FLAGS := -std=c11 $(SIZE) $(WARN) -Wno-deprecated-declarations -D_GNU_SOURCE -D_DARWIN_C_SOURCE $(INCLUDES)

ifeq ($(UNAME),Darwin)
LINK := $(SIZE) -Wl,-dead_strip $(LINK_EXTRA)
LIBS := -lpthread
else
# libstdc++ is linked in: the program then needs only the C library, and starts faster.
LINK := $(SIZE) -Wl,--gc-sections -Wl,-z,relro,-z,now -Wl,--hash-style=gnu -pie $(LINK_EXTRA)
ifndef SAN
LINK += -static-libstdc++ -static-libgcc
endif
LIBS := -lpthread -lutil -ldl
SOLO_FLAGS += -fPIE
ENGINE_FLAGS += -fPIE
C_FLAGS += -fPIE
endif

SOLO := $(filter-out src/main.cpp,$(wildcard src/*.cpp))
# The parts of the engine a coding agent uses; HTML conversion is not one of them.
ENGINE := $(filter-out ../engine/src/html%.cpp,$(wildcard ../engine/src/*.cpp))
NATIVE := $(wildcard ../native/src/proc*.c) $(wildcard ../native/src/jail*.c) ../native/src/sha256.c \
	../native/src/common.c ../native/src/files.c ../native/src/tape.c ../native/src/tape_json.c
LIB_OBJECTS := $(SOLO:src/%.cpp=$(BUILD)/solo/%.o) $(ENGINE:../engine/src/%.cpp=$(BUILD)/engine/%.o) \
	$(NATIVE:../native/src/%.c=$(BUILD)/native/%.o)
UNIT_TESTS := $(patsubst tests/%.cpp,$(BUILD)/tests/%,$(wildcard tests/test_*.cpp))

.PHONY: all test unit unit-binaries e2e bench clean macos-arm64 linux-arm64 table
all: $(BUILD)/recode-solo

$(BUILD)/recode-solo.sym: $(BUILD)/solo/main.o $(LIB_OBJECTS)
	@echo "  LINK $@"
	@$(CXX) $(LINK) -o $@ $^ $(LIBS)
$(BUILD)/recode-solo: $(BUILD)/recode-solo.sym
ifneq ($(SAN)$(CROSS),)
	cp $< $@
else
	$(or $(STRIP),strip) -o $@ $<
endif

# Loops over every byte of a stream are worth their size; the rest is not.
$(BUILD)/solo/json.o $(BUILD)/solo/redact.o: SOLO_FLAGS += $(if $(SAN),,-O2)
$(BUILD)/native/sha256.o: C_FLAGS += $(if $(SAN),,-O2)

$(BUILD)/solo/%.o: src/%.cpp
	@mkdir -p $(@D)
	@echo "  CXX  $@"
	@$(CXX) $(SOLO_FLAGS) -MMD -MP -c -o $@ $<
$(BUILD)/engine/%.o: ../engine/src/%.cpp
	@mkdir -p $(@D)
	@echo "  CXX  $@"
	@$(CXX) $(ENGINE_FLAGS) -MMD -MP -c -o $@ $<
$(BUILD)/native/%.o: ../native/src/%.c
	@mkdir -p $(@D)
	@echo "  CC   $@"
	@$(CC) $(C_FLAGS) -MMD -MP -c -o $@ $<
$(BUILD)/tests/%: tests/%.cpp tests/check.hpp tests/project.hpp $(LIB_OBJECTS)
	@mkdir -p $(@D)
	@echo "  LINK $@"
	@$(CXX) $(SOLO_FLAGS) $(LINK) -MMD -MP -o $@ $< $(LIB_OBJECTS) $(LIBS)

unit-binaries: $(UNIT_TESTS)
unit: $(UNIT_TESTS)
	@set -e; for t in $(UNIT_TESTS); do ./$$t; done
e2e: $(BUILD)/recode-solo
	$(PYTHON) -I tests/e2e.py $(abspath $(BUILD)/recode-solo)
table:
	$(PYTHON) -I tools/models.py --check
test: table unit e2e

bench: all
	$(PYTHON) -I bench/bench.py --solo $(abspath $(BUILD)/recode-solo)

macos-arm64:
	$(MAKE) MACOS=1 CROSS=1 LTO= BUILD=build/macos-arm64 CXX="$(ZIG) c++ -target aarch64-macos.13.0" \
		CC="$(ZIG) cc -target aarch64-macos.13.0 -Itools/darwin-shim" LINK_EXTRA=-Wl,-s all
linux-arm64:
	$(MAKE) CROSS=1 LTO= BUILD=build/linux-arm64 CXX="$(ZIG) c++ -target aarch64-linux-gnu.2.31" \
		CC="$(ZIG) cc -target aarch64-linux-gnu.2.31" LINK_EXTRA=-s all unit-binaries

clean:
	rm -rf build
-include $(wildcard $(BUILD)/*/*.d)
