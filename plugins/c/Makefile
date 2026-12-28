CC ?= cc
CFLAGS ?= -std=c11 -Wall -Wextra -Werror -O2

.PHONY: test wasi-example clean

test:
	$(CC) $(CFLAGS) -o /tmp/test_spock_trace test_spock_trace.c
	/tmp/test_spock_trace
	rm -f /tmp/test_spock_trace

wasi-example:
	mkdir -p examples/build
	zig cc -target wasm32-wasi -std=c11 -O2 -o examples/build/dst_counter.wasm examples/dst_counter.c
	spock test examples/counter.spock --local

clean:
	rm -rf examples/build /tmp/test_spock_trace
