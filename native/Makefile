# Build and test the C native layer without cargo.
#   make test            every module
#   make test-proc       one module (proc, jail, tape, files, watch, memory, clone)
#   make test SAN=address,undefined
#   make test WERROR=1      warnings fail the build (CI sets it)

CC ?= cc
CFLAGS ?= -std=c11 -O2 -g -Wall -Wextra -Wno-deprecated-declarations
CPPFLAGS += -D_GNU_SOURCE -D_DARWIN_C_SOURCE -Iinclude -Isrc -Itests
LDLIBS +=
ifeq ($(shell uname),Linux)
LDLIBS += -lutil -lpthread
endif
ifdef SAN
CFLAGS += -fsanitize=$(SAN) -fno-omit-frame-pointer
endif
ifdef WERROR
CFLAGS += -Werror
endif

BUILD := build
COMMON := src/common.c
PROC := $(wildcard src/proc*.c)
JAIL := $(wildcard src/jail*.c)
TAPE := $(wildcard src/tape*.c) $(wildcard src/sha256*.c)
FILES := $(wildcard src/files*.c)
WATCH := $(wildcard src/watch*.c)
MEMORY := $(wildcard src/memory*.c)
CLONE := $(wildcard src/clone*.c)

.PHONY: test test-proc test-proc-loop test-jail test-tape test-files test-watch test-memory test-clone clean
test: test-proc test-proc-loop test-jail test-tape test-files test-watch test-memory test-clone

test-proc: $(BUILD)/test_proc $(BUILD)/test_proc_usage $(BUILD)/test_spawn_cost
	./$(BUILD)/test_proc
	./$(BUILD)/test_proc_usage
	./$(BUILD)/test_spawn_cost

test-proc-loop: $(BUILD)/test_proc_loop
	./$(BUILD)/test_proc_loop

test-jail: $(BUILD)/test_jail $(BUILD)/test_jail_places $(BUILD)/test_jail_home $(BUILD)/test_jail_ports $(BUILD)/test_jail_inside
	./$(BUILD)/test_jail
	./$(BUILD)/test_jail_places
	./$(BUILD)/test_jail_home
	./$(BUILD)/test_jail_ports
	./$(BUILD)/test_jail_inside

test-tape: $(BUILD)/test_tape
	./$(BUILD)/test_tape

test-files: $(BUILD)/test_files
	./$(BUILD)/test_files

test-watch: $(BUILD)/test_watch
	./$(BUILD)/test_watch

test-memory: $(BUILD)/test_memory
	./$(BUILD)/test_memory

test-clone: $(BUILD)/test_clone
	./$(BUILD)/test_clone

$(BUILD)/test_proc: tests/test_proc.c tests/proc_helpers.h $(PROC) $(COMMON) include/recode_native.h
	@mkdir -p $(BUILD)
	$(CC) $(CPPFLAGS) $(CFLAGS) -o $@ tests/test_proc.c $(PROC) $(COMMON) $(LDLIBS)

$(BUILD)/test_proc_loop: tests/test_proc_loop.c $(PROC) $(COMMON) include/recode_native.h
	@mkdir -p $(BUILD)
	$(CC) $(CPPFLAGS) $(CFLAGS) -o $@ tests/test_proc_loop.c $(PROC) $(COMMON) $(LDLIBS)

$(BUILD)/test_proc_usage: tests/test_proc_usage.c $(PROC) $(COMMON) include/recode_native.h
	@mkdir -p $(BUILD)
	$(CC) $(CPPFLAGS) $(CFLAGS) -o $@ tests/test_proc_usage.c $(PROC) $(COMMON) $(LDLIBS)

$(BUILD)/test_spawn_cost: tests/test_spawn_cost.c $(PROC) $(COMMON) include/recode_native.h
	@mkdir -p $(BUILD)
	$(CC) $(CPPFLAGS) $(CFLAGS) -o $@ tests/test_spawn_cost.c $(PROC) $(COMMON) $(LDLIBS)

# The jail test binaries are their own launchers. They run jailed commands with plain fork/exec so
# they do not depend on the proc module.
$(BUILD)/test_jail $(BUILD)/test_jail_places $(BUILD)/test_jail_home $(BUILD)/test_jail_ports $(BUILD)/test_jail_inside: $(BUILD)/%: tests/%.c tests/jail_runner.h tests/jail_helper.c \
		tests/jail_helper.h $(JAIL) $(COMMON) include/recode_native.h
	@mkdir -p $(BUILD)
	$(CC) $(CPPFLAGS) $(CFLAGS) -o $@ $< tests/jail_helper.c $(JAIL) $(COMMON) $(LDLIBS)

$(BUILD)/test_tape: tests/test_tape.c $(TAPE) $(COMMON) include/recode_native.h
	@mkdir -p $(BUILD)
	$(CC) $(CPPFLAGS) $(CFLAGS) -o $@ tests/test_tape.c $(TAPE) $(COMMON) $(LDLIBS)

$(BUILD)/test_files: tests/test_files.c $(FILES) $(COMMON) include/recode_native.h
	@mkdir -p $(BUILD)
	$(CC) $(CPPFLAGS) $(CFLAGS) -o $@ tests/test_files.c $(FILES) $(COMMON) $(LDLIBS)

$(BUILD)/test_watch: tests/test_watch.c $(WATCH) $(COMMON) include/recode_native.h
	@mkdir -p $(BUILD)
	$(CC) $(CPPFLAGS) $(CFLAGS) -o $@ tests/test_watch.c $(WATCH) $(COMMON) $(LDLIBS)

$(BUILD)/test_memory: tests/test_memory.c $(MEMORY) $(COMMON) include/recode_native.h
	@mkdir -p $(BUILD)
	$(CC) $(CPPFLAGS) $(CFLAGS) -o $@ tests/test_memory.c $(MEMORY) $(COMMON) $(LDLIBS)

$(BUILD)/test_clone: tests/test_clone.c $(CLONE) $(FILES) $(COMMON) include/recode_native.h
	@mkdir -p $(BUILD)
	$(CC) $(CPPFLAGS) $(CFLAGS) -o $@ tests/test_clone.c $(CLONE) $(FILES) $(COMMON) $(LDLIBS)

clean:
	rm -rf $(BUILD)
