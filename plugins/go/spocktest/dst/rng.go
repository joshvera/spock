package dst

const (
	splitMixGamma uint64 = 0x9e3779b97f4a7c15
	splitMixMul1  uint64 = 0xbf58476d1ce4e5b9
	splitMixMul2  uint64 = 0x94d049bb133111eb
)

// Rng is a deterministic SplitMix64 pseudorandom number generator seeded from
// SPOCK_SEED with zero OS entropy. Its output sequence is bit-identical to
// spock_trace::dst::Rng and spock-dst-wasm's internal PRNG.
type Rng struct {
	state uint64
}

// NewRng constructs a deterministic Rng from an explicit seed.
func NewRng(seed uint64) *Rng {
	return &Rng{state: seed ^ splitMixGamma}
}

// NewRngFromEnv constructs a deterministic Rng seeded from SPOCK_SEED.
func NewRngFromEnv() *Rng {
	return NewRng(EnvSeed())
}

// Uint64 returns the next pseudorandom 64-bit unsigned integer.
func (r *Rng) Uint64() uint64 {
	r.state += splitMixGamma
	z := r.state
	z = (z ^ (z >> 30)) * splitMixMul1
	z = (z ^ (z >> 27)) * splitMixMul2
	return z ^ (z >> 31)
}

// Uint32 returns the high 32 bits of the next SplitMix64 word.
func (r *Rng) Uint32() uint32 {
	return uint32(r.Uint64() >> 32)
}

// Intn returns a uniform integer in [0, bound). It returns 0 if bound <= 0.
func (r *Rng) Intn(bound int) int {
	if bound <= 0 {
		return 0
	}
	return int(r.Uint64() % uint64(bound))
}

// ChancePct returns true with probability pct/100 (clamped to [0, 100]).
func (r *Rng) ChancePct(pct int) bool {
	if pct <= 0 {
		return false
	}
	if pct >= 100 {
		// Consume one step so RNG progression stays deterministic even at 100%.
		_ = r.Uint64()
		return true
	}
	return int(r.Uint64()%100) < pct
}

// Shuffle pseudo-randomizes the order of n elements using Fisher-Yates,
// matching the math/rand.Rand.Shuffle signature.
func (r *Rng) Shuffle(n int, swap func(i, j int)) {
	for i := n - 1; i > 0; i-- {
		j := r.Intn(i + 1)
		swap(i, j)
	}
}

// ShuffleSlice shuffles a slice in place using Fisher-Yates.
func ShuffleSlice[S ~[]E, E any](r *Rng, items S) {
	r.Shuffle(len(items), func(i, j int) {
		items[i], items[j] = items[j], items[i]
	})
}

// Choose picks a random element from items. It returns the zero value and false
// when items is empty.
func Choose[S ~[]E, E any](r *Rng, items S) (E, bool) {
	if len(items) == 0 {
		var zero E
		return zero, false
	}
	return items[r.Intn(len(items))], true
}
