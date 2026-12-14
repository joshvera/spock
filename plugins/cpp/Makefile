CXX ?= c++
CXXFLAGS ?= -std=c++20 -Wall -Wextra -Werror -O2

.PHONY: test wasi-example clean

test:
	$(CXX) $(CXXFLAGS) -o /tmp/test_spock_trace_cpp test_spock_trace.cpp
	/tmp/test_spock_trace_cpp
	rm -f /tmp/test_spock_trace_cpp

wasi-example:
	mkdir -p examples/build
	zig c++ -target wasm32-wasi -std=c++20 -fno-exceptions -O2 -o examples/build/dst_counter.wasm examples/dst_counter.cpp
	(cd examples && spock test counter.spock --local)

clean:
	rm -rf examples/build /tmp/test_spock_trace_cpp
