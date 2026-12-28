package dst

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"sync"
)

// CtlPath is the path of the host DST control plane character device exposed
// inside spock-dst-wasm.
const CtlPath = "/dev/spock_ctl"

// Intensity selects an ambient chaos preset supported by the host control plane.
type Intensity string

const (
	IntensityLow    Intensity = "low"
	IntensityMedium Intensity = "medium"
	IntensityHigh   Intensity = "high"
)

// VFSStats holds virtual filesystem telemetry returned by Ctl.VFSStats.
type VFSStats struct {
	Writes      uint64 `json:"writes"`
	Reads       uint64 `json:"reads"`
	Syncs       uint64 `json:"syncs"`
	IOErrs      uint64 `json:"ioerrs"`
	ENOSPC      uint64 `json:"enospc"`
	TornWrites  uint64 `json:"torn_writes"`
	PowerLosses uint64 `json:"power_losses"`
	Corrupts    uint64 `json:"corrupts"`
	TotalBytes  uint64 `json:"total_bytes"`
	DirtyFiles  uint64 `json:"dirty_files"`
}

// VirtualTime holds a snapshot of the sandbox's deterministic clocks returned
// by Ctl.TimeNow.
type VirtualTime struct {
	WallNS   uint64 `json:"wall_ns"`
	WallMS   uint64 `json:"wall_ms"`
	MonoNS   uint64 `json:"mono_ns"`
	MonoMS   uint64 `json:"mono_ms"`
	WarpedMS uint64 `json:"warped_ms"`
}

// NetStats holds virtual network telemetry returned by Ctl.NetStats.
type NetStats struct {
	Sent       uint64 `json:"sent"`
	Dropped    uint64 `json:"dropped"`
	Duplicated uint64 `json:"duplicated"`
	Delivered  uint64 `json:"delivered"`
}

// ChaosStatus describes the active fault probabilities configured by
// Ctl.FaultsChaos.
type ChaosStatus struct {
	Intensity      string `json:"intensity"`
	VFSWriteErrPct uint8  `json:"vfs_write_err_pct"`
	NetDropPct     uint8  `json:"net_drop_pct"`
}

// TraceEvent is a single host-recorded event returned by Ctl.TraceRead.
type TraceEvent struct {
	Channel string          `json:"channel"`
	AtMS    uint64          `json:"at_ms"`
	Event   json.RawMessage `json:"event"`
}

// Ctl is a client for the deterministic sandbox host control plane
// (/dev/spock_ctl JSON-lines protocol). Ctl is safe for concurrent use.
type Ctl struct {
	mu     sync.Mutex
	writer io.Writer
	reader *bufio.Reader
	closer io.Closer
}

// Connect opens /dev/spock_ctl. It returns an error (typically os.ErrNotExist)
// when called outside spock-dst-wasm.
func Connect() (*Ctl, error) {
	f, err := os.OpenFile(CtlPath, os.O_RDWR, 0)
	if err != nil {
		return nil, fmt.Errorf("dst: open %s: %w", CtlPath, err)
	}
	return NewCtl(f), nil
}

// TryConnect opens /dev/spock_ctl if running inside spock-dst-wasm, or returns
// nil when running natively.
func TryConnect() *Ctl {
	c, err := Connect()
	if err != nil {
		return nil
	}
	return c
}

// NewCtl wraps an arbitrary io.ReadWriter using the /dev/spock_ctl JSON-lines
// protocol. If rw implements io.Closer, Close will close it.
func NewCtl(rw io.ReadWriter) *Ctl {
	c := &Ctl{
		writer: rw,
		reader: bufio.NewReaderSize(rw, 4096),
	}
	if cl, ok := rw.(io.Closer); ok {
		c.closer = cl
	}
	return c
}

// Close closes the underlying /dev/spock_ctl handle if any.
func (c *Ctl) Close() error {
	if c == nil {
		return nil
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.closer == nil {
		return nil
	}
	err := c.closer.Close()
	c.closer = nil
	return err
}

// Call sends a raw JSON-line request to /dev/spock_ctl and decodes the JSON
// response into a map. It returns an error if the host responds with ok != true.
func (c *Ctl) Call(req any) (map[string]any, error) {
	raw, err := c.callRaw(req)
	if err != nil {
		return nil, err
	}
	var out map[string]any
	if err := json.Unmarshal(raw, &out); err != nil {
		return nil, fmt.Errorf("dst: decode ctl reply: %w", err)
	}
	return out, nil
}

func (c *Ctl) callRaw(req any) ([]byte, error) {
	if c == nil {
		return nil, errors.New("dst: nil Ctl")
	}
	var payload bytes.Buffer
	enc := json.NewEncoder(&payload)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(req); err != nil {
		return nil, fmt.Errorf("dst: encode ctl request: %w", err)
	}

	c.mu.Lock()
	defer c.mu.Unlock()

	if _, err := c.writer.Write(payload.Bytes()); err != nil {
		return nil, fmt.Errorf("dst: write ctl request: %w", err)
	}

	line, err := c.reader.ReadBytes('\n')
	if err != nil && !(errors.Is(err, io.EOF) && len(bytes.TrimSpace(line)) > 0) {
		return nil, fmt.Errorf("dst: read ctl reply: %w", err)
	}
	trimmed := bytes.TrimSpace(line)
	if len(trimmed) == 0 {
		return nil, errors.New("dst: empty ctl reply")
	}

	var status struct {
		OK    bool   `json:"ok"`
		Error string `json:"error"`
	}
	if err := json.Unmarshal(trimmed, &status); err != nil {
		return nil, fmt.Errorf("dst: invalid ctl reply JSON: %w", err)
	}
	if !status.OK {
		msg := status.Error
		if msg == "" {
			msg = "spock_ctl request failed"
		}
		return nil, fmt.Errorf("dst: ctl error: %s", msg)
	}
	return trimmed, nil
}

func (c *Ctl) callInto(req any, dst any) error {
	raw, err := c.callRaw(req)
	if err != nil {
		return err
	}
	if dst == nil {
		return nil
	}
	if err := json.Unmarshal(raw, dst); err != nil {
		return fmt.Errorf("dst: decode ctl reply: %w", err)
	}
	return nil
}

// Ping checks connectivity with the host control plane and returns host metadata.
func (c *Ctl) Ping() (map[string]any, error) {
	return c.Call(map[string]any{"op": "ping"})
}

// VFSPowerLoss discards all unsynced dirty VFS writes, reverting every file to
// its last fsync'd durable state. Returns the cumulative power-loss count.
func (c *Ctl) VFSPowerLoss() (uint64, error) {
	var resp struct {
		PowerLosses uint64 `json:"power_losses"`
	}
	if err := c.callInto(map[string]any{"op": "vfs.power_loss"}, &resp); err != nil {
		return 0, err
	}
	return resp.PowerLosses, nil
}

// VFSInjectWriteErr arms an EIO error after countdown subsequent VFS writes
// (0 means the very next write fails).
func (c *Ctl) VFSInjectWriteErr(countdown uint32) error {
	return c.callInto(map[string]any{
		"op":    "vfs.inject_write_err",
		"count": countdown,
	}, nil)
}

// VFSInjectTornWrite arms a partial/torn write on the next VFS write: at most
// maxBytes are written to the dirty buffer before returning EIO.
func (c *Ctl) VFSInjectTornWrite(maxBytes int) error {
	if maxBytes < 0 {
		maxBytes = 0
	}
	return c.callInto(map[string]any{
		"op":        "vfs.inject_torn_write",
		"max_bytes": maxBytes,
	}, nil)
}

// VFSSetMaxBytes sets a virtual disk space quota in bytes (causing ENOSPC when
// exceeded), or clears the quota when limit is nil.
func (c *Ctl) VFSSetMaxBytes(limit *uint64) error {
	return c.callInto(map[string]any{
		"op":    "vfs.set_max_bytes",
		"bytes": limit,
	}, nil)
}

// VFSCorruptFile XOR-flips the byte at offset in both dirty and durable layers
// of path to simulate silent on-disk bit-rot. Returns true if the file was modified.
func (c *Ctl) VFSCorruptFile(path string, offset int, xorMask byte) (bool, error) {
	if offset < 0 {
		return false, errors.New("dst: VFSCorruptFile offset must be non-negative")
	}
	var resp struct {
		Changed bool `json:"changed"`
	}
	err := c.callInto(map[string]any{
		"op":       "vfs.corrupt_file",
		"path":     path,
		"offset":   offset,
		"xor_mask": xorMask,
	}, &resp)
	if err != nil {
		return false, err
	}
	return resp.Changed, nil
}

// VFSStats returns virtual filesystem telemetry counters.
func (c *Ctl) VFSStats() (VFSStats, error) {
	var stats VFSStats
	if err := c.callInto(map[string]any{"op": "vfs.stats"}, &stats); err != nil {
		return VFSStats{}, err
	}
	return stats, nil
}

// TimeNow returns a snapshot of the sandbox's deterministic monotonic and wall clocks.
func (c *Ctl) TimeNow() (VirtualTime, error) {
	var vt VirtualTime
	if err := c.callInto(map[string]any{"op": "time.now"}, &vt); err != nil {
		return VirtualTime{}, err
	}
	return vt, nil
}

// TimeAdvanceMs instantly advances both monotonic and wall virtual clocks by ms
// milliseconds and returns the resulting wall clock in milliseconds.
func (c *Ctl) TimeAdvanceMs(ms uint64) (uint64, error) {
	var resp struct {
		WallMS uint64 `json:"wall_ms"`
	}
	if err := c.callInto(map[string]any{
		"op": "time.advance_ms",
		"ms": ms,
	}, &resp); err != nil {
		return 0, err
	}
	return resp.WallMS, nil
}

// TimeJumpWallMs jumps ONLY the virtual wall clock forward or backward by
// deltaMs milliseconds (simulating NTP clock skew or leap seconds) without
// affecting the monotonic clock. Returns the resulting wall clock in milliseconds.
func (c *Ctl) TimeJumpWallMs(deltaMs int64) (uint64, error) {
	var resp struct {
		WallMS uint64 `json:"wall_ms"`
	}
	if err := c.callInto(map[string]any{
		"op":       "time.jump_wall_ms",
		"delta_ms": deltaMs,
	}, &resp); err != nil {
		return 0, err
	}
	return resp.WallMS, nil
}

// NetPartitionNode isolates or reconnects a single node in the virtual network.
func (c *Ctl) NetPartitionNode(node uint32, isolated bool) error {
	return c.callInto(map[string]any{
		"op":       "net.partition",
		"node":     node,
		"isolated": isolated,
	}, nil)
}

// NetPartitionLink blocks or unblocks traffic between from and to. When
// asymmetric is false, both directions are affected.
func (c *Ctl) NetPartitionLink(from, to uint32, blocked, asymmetric bool) error {
	return c.callInto(map[string]any{
		"op":         "net.partition",
		"from":       from,
		"to":         to,
		"blocked":    blocked,
		"asymmetric": asymmetric,
	}, nil)
}

// NetHeal clears all node and link partitions in the virtual network.
func (c *Ctl) NetHeal() error {
	return c.callInto(map[string]any{"op": "net.heal"}, nil)
}

// NetSetFaults configures virtual network drop, reorder, and duplicate percentages.
func (c *Ctl) NetSetFaults(dropPct, reorderPct, duplicatePct uint8) error {
	return c.callInto(map[string]any{
		"op":            "net.set_faults",
		"drop_pct":      dropPct,
		"reorder_pct":   reorderPct,
		"duplicate_pct": duplicatePct,
	}, nil)
}

// NetStats returns virtual network packet telemetry counters.
func (c *Ctl) NetStats() (NetStats, error) {
	var stats NetStats
	if err := c.callInto(map[string]any{"op": "net.stats"}, &stats); err != nil {
		return NetStats{}, err
	}
	return stats, nil
}

// FaultsChaos enables ambient seeded chaos at the requested intensity across
// the given domains (e.g. "vfs", "net"). When no domains are specified, the
// host enables chaos across all supported domains.
func (c *Ctl) FaultsChaos(intensity Intensity, domains ...string) (ChaosStatus, error) {
	req := map[string]any{
		"op":        "faults.chaos",
		"intensity": string(intensity),
	}
	if len(domains) > 0 {
		req["domains"] = domains
	}
	var status ChaosStatus
	if err := c.callInto(req, &status); err != nil {
		return ChaosStatus{}, err
	}
	return status, nil
}

// FaultsClear clears all injected VFS and network faults, quotas, and partitions.
func (c *Ctl) FaultsClear() error {
	return c.callInto(map[string]any{"op": "faults.clear"}, nil)
}

// TraceEnable enables host-side event recording on the specified channels
// (e.g. "vfs", "net", "clock", "faults", "snapshot"). If no channels are
// passed, all channels ("*") are enabled.
func (c *Ctl) TraceEnable(channels ...string) error {
	req := map[string]any{"op": "trace.enable"}
	if len(channels) > 0 {
		req["channels"] = channels
	}
	return c.callInto(req, nil)
}

// TraceDisable disables all host-side event recording.
func (c *Ctl) TraceDisable() error {
	return c.callInto(map[string]any{"op": "trace.disable"}, nil)
}

// TraceRead returns host-recorded trace events. Pass channel == "" to read
// events across all channels.
func (c *Ctl) TraceRead(channel string) ([]TraceEvent, error) {
	req := map[string]any{"op": "trace.read"}
	if channel != "" {
		req["channel"] = channel
	}
	var resp struct {
		Events []TraceEvent `json:"events"`
	}
	if err := c.callInto(req, &resp); err != nil {
		return nil, err
	}
	return resp.Events, nil
}

// SnapshotSave saves a named host-side snapshot of the VFS and virtual clocks mid-run.
func (c *Ctl) SnapshotSave(name string) error {
	return c.callInto(map[string]any{
		"op":   "snapshot.save",
		"name": name,
	}, nil)
}

// SnapshotRestore restores a previously saved host-side snapshot mid-run.
func (c *Ctl) SnapshotRestore(name string) error {
	return c.callInto(map[string]any{
		"op":   "snapshot.restore",
		"name": name,
	}, nil)
}
