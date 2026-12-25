# The spawn benchmark, linked with the native layer of this checkout or of another one:
#   make NATIVE=/path/to/other/checkout/native OUT=build/spawn-before
NATIVE ?= ../../native
OUT ?= build/spawn
$(OUT): spawn.c $(wildcard $(NATIVE)/src/*.c)
	@mkdir -p $(dir $(OUT))
	$(CC) -std=c11 -O2 -D_GNU_SOURCE -I$(NATIVE)/include -I$(NATIVE)/src -o $@ spawn.c $(NATIVE)/src/proc*.c $(NATIVE)/src/common.c -lpthread -lutil
