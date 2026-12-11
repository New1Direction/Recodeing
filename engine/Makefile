# Build and test the C++ engine without cargo.
#   make test              every module
#   make test-regex        one module (regex, glob, fuzzy, diff, html, search)
#   make test SAN=address,undefined
#   make test WERROR=1      warnings fail the build (CI sets it)

CXX ?= c++
CXXFLAGS ?= -std=c++20 -O2 -g -Wall -Wextra -fno-rtti
CPPFLAGS += -Iinclude -Isrc -Itests
LDLIBS +=
ifeq ($(shell uname),Linux)
LDLIBS += -lpthread
endif
ifdef SAN
CXXFLAGS += -fsanitize=$(SAN) -fno-omit-frame-pointer
endif
ifdef WERROR
CXXFLAGS += -Werror
endif

BUILD := build
COMMON := src/common.cpp
REGEX := $(wildcard src/regex*.cpp)
GLOB := $(wildcard src/glob*.cpp)
FUZZY := $(wildcard src/fuzzy*.cpp)
DIFF := $(wildcard src/diff*.cpp) $(wildcard src/patch*.cpp) $(wildcard src/locate*.cpp)
HTML := $(wildcard src/html*.cpp)
SEARCH := $(wildcard src/walk*.cpp) $(wildcard src/search*.cpp) $(wildcard src/files*.cpp)
HEADERS := include/recode_engine.h $(wildcard src/*.hpp) tests/check.hpp

.PHONY: test test-regex test-glob test-fuzzy test-diff test-html test-search clean
test: test-regex test-glob test-fuzzy test-diff test-html test-search

test-regex: $(BUILD)/test_regex
	./$(BUILD)/test_regex
test-glob: $(BUILD)/test_glob
	./$(BUILD)/test_glob
test-fuzzy: $(BUILD)/test_fuzzy
	./$(BUILD)/test_fuzzy
test-diff: $(BUILD)/test_diff
	./$(BUILD)/test_diff
test-html: $(BUILD)/test_html
	./$(BUILD)/test_html
test-search: $(BUILD)/test_search
	./$(BUILD)/test_search

$(BUILD)/test_regex: tests/test_regex.cpp $(REGEX) $(COMMON) $(HEADERS)
	@mkdir -p $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) -o $@ tests/test_regex.cpp $(REGEX) $(COMMON) $(LDLIBS)

$(BUILD)/test_glob: tests/test_glob.cpp $(GLOB) $(COMMON) $(HEADERS)
	@mkdir -p $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) -o $@ tests/test_glob.cpp $(GLOB) $(COMMON) $(LDLIBS)

$(BUILD)/test_fuzzy: tests/test_fuzzy.cpp $(FUZZY) $(COMMON) $(HEADERS)
	@mkdir -p $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) -o $@ tests/test_fuzzy.cpp $(FUZZY) $(COMMON) $(LDLIBS)

$(BUILD)/test_diff: tests/test_diff.cpp $(DIFF) $(COMMON) $(HEADERS)
	@mkdir -p $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) -o $@ tests/test_diff.cpp $(DIFF) $(COMMON) $(LDLIBS)

$(BUILD)/test_html: tests/test_html.cpp $(HTML) $(COMMON) $(HEADERS)
	@mkdir -p $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) -o $@ tests/test_html.cpp $(HTML) $(COMMON) $(LDLIBS)

# The searcher uses the regex engine, globs and the fuzzy ranker.
$(BUILD)/test_search: tests/test_search.cpp $(SEARCH) $(REGEX) $(GLOB) $(FUZZY) $(COMMON) $(HEADERS)
	@mkdir -p $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) -o $@ tests/test_search.cpp $(SEARCH) $(REGEX) $(GLOB) $(FUZZY) $(COMMON) $(LDLIBS)

clean:
	rm -rf $(BUILD)
