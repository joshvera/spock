// Package dst provides a zero-dependency Deterministic Simulation Testing (DST)
// guest SDK for Go programs compiled for either native execution or WASI
// (GOOS=wasip1 GOARCH=wasm) under spock-dst-wasm.
//
// Typical usage inside a WASI DST harness:
//
//	rng := dst.NewRngFromEnv()
//	ctl, err := dst.Connect()
//	if err != nil {
//		panic(err)
//	}
//	defer ctl.Close()
//
//	out := dst.StdoutEmitter()
//	defer out.Flush()
//
//	_, _ = ctl.FaultsChaos(dst.IntensityMedium, "vfs")
//	_, _ = ctl.TimeAdvanceMs(60_000)
//	_ = out.Init(map[string]any{"ok": true})
//	_ = out.Step("State::tick", []any{rng.Intn(4)}, map[string]any{"ok": true})
package dst
