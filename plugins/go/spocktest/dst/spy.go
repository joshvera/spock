package dst

import "sync"

// SpyAction configures how a Spy handles a single queued invocation.
type SpyAction[R any] struct {
	override bool
	value    R
}

// CallThrough returns a SpyAction that delegates the invocation to the real function.
func CallThrough[R any]() SpyAction[R] {
	return SpyAction[R]{override: false}
}

// Return returns a SpyAction that bypasses the real function and returns val.
func Return[R any](val R) SpyAction[R] {
	return SpyAction[R]{override: true, value: val}
}

// Spy is an in-process generic programmable spy for DST harnesses.
// It records every invoked argument of type A and optionally overrides the
// return value of type R according to a FIFO queue of programmed behaviors.
// When the queue is empty, Invoke delegates to the real function.
//
// Spy is safe for concurrent use by multiple goroutines.
type Spy[A, R any] struct {
	mu    sync.Mutex
	calls []A
	queue []SpyAction[R]
}

// NewSpy creates a new Spy with no recorded calls and an empty behavior queue.
func NewSpy[A, R any]() *Spy[A, R] {
	return &Spy[A, R]{}
}

// CallThrough appends a pass-through behavior to the spy's FIFO queue and
// returns s for fluent chaining.
func (s *Spy[A, R]) CallThrough() *Spy[A, R] {
	s.mu.Lock()
	s.queue = append(s.queue, CallThrough[R]())
	s.mu.Unlock()
	return s
}

// Return appends a return-override behavior to the spy's FIFO queue and
// returns s for fluent chaining.
func (s *Spy[A, R]) Return(val R) *Spy[A, R] {
	s.mu.Lock()
	s.queue = append(s.queue, Return(val))
	s.mu.Unlock()
	return s
}

// Sequence appends multiple SpyAction behaviors to the spy's FIFO queue and
// returns s for fluent chaining.
func (s *Spy[A, R]) Sequence(actions ...SpyAction[R]) *Spy[A, R] {
	s.mu.Lock()
	s.queue = append(s.queue, actions...)
	s.mu.Unlock()
	return s
}

// ClearBehaviors discards any remaining queued behaviors without clearing
// recorded calls.
func (s *Spy[A, R]) ClearBehaviors() {
	s.mu.Lock()
	s.queue = nil
	s.mu.Unlock()
}

// Reset clears both recorded calls and queued behaviors.
func (s *Spy[A, R]) Reset() {
	s.mu.Lock()
	s.calls = nil
	s.queue = nil
	s.mu.Unlock()
}

// Invoke runs real(arg) unless the next queued behavior overrides the return
// value, and records arg in the call log.
func (s *Spy[A, R]) Invoke(arg A, real func(A) R) R {
	s.mu.Lock()
	var next SpyAction[R]
	if len(s.queue) > 0 {
		next = s.queue[0]
		s.queue = s.queue[1:]
	}
	s.mu.Unlock()

	var out R
	if next.override {
		out = next.value
	} else {
		out = real(arg)
	}

	s.mu.Lock()
	s.calls = append(s.calls, arg)
	s.mu.Unlock()
	return out
}

// Calls returns a copy of all arguments passed to Invoke in call order.
func (s *Spy[A, R]) Calls() []A {
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.calls) == 0 {
		return nil
	}
	out := make([]A, len(s.calls))
	copy(out, s.calls)
	return out
}

// CallCount returns the total number of recorded Invoke calls.
func (s *Spy[A, R]) CallCount() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return len(s.calls)
}
