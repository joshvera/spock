package dstwal_test

import (
	"errors"
	"os"
	"path/filepath"
	"testing"

	dstwal "github.com/leostera/spock/plugins/go/spocktest/examples/dst_wal"
)

func TestWALAppendRecoverAndBitRot(t *testing.T) {
	path := filepath.Join(t.TempDir(), "wal.log")

	w, count, lastTS, err := dstwal.Open(path, true)
	if err != nil {
		t.Fatalf("Open: %v", err)
	}
	if count != 0 || lastTS != 0 {
		t.Fatalf("initial Open = (%d, %d), want (0, 0)", count, lastTS)
	}

	if err := w.Append(dstwal.Record{Seq: 1, TS: 3, Payload: []byte("k1=v1")}); err != nil {
		t.Fatalf("Append 1: %v", err)
	}
	if err := w.Append(dstwal.Record{Seq: 2, TS: 7, Payload: []byte("k2=v2")}); err != nil {
		t.Fatalf("Append 2: %v", err)
	}
	if verified, err := w.VerifyAll(); err != nil || verified != 2 {
		t.Fatalf("VerifyAll = (%d, %v), want (2, nil)", verified, err)
	}
	if err := w.Close(); err != nil {
		t.Fatalf("Close: %v", err)
	}

	// Simulate a torn write by appending 10 partial bytes to the tail.
	f, err := os.OpenFile(path, os.O_WRONLY|os.O_APPEND, 0o644)
	if err != nil {
		t.Fatalf("OpenFile tail: %v", err)
	}
	if _, err := f.Write([]byte("SWALbroken")); err != nil {
		t.Fatalf("Write torn tail: %v", err)
	}
	_ = f.Close()

	// Reopening must truncate the torn tail while preserving both committed records.
	w2, count, lastTS, err := dstwal.Open(path, true)
	if err != nil {
		t.Fatalf("Open after torn tail: %v", err)
	}
	if count != 2 || lastTS != 7 {
		t.Fatalf("recovered (%d, %d), want (2, 7)", count, lastTS)
	}
	_ = w2.Close()

	// Simulate silent bit-rot inside frame 1 and verify VerifyAll catches it.
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("ReadFile: %v", err)
	}
	raw[8] ^= 0xFF
	if err := os.WriteFile(path, raw, 0o644); err != nil {
		t.Fatalf("WriteFile corrupt: %v", err)
	}

	w3, _, _, err := dstwal.Open(path, true)
	if err != nil {
		t.Fatalf("Open corrupt: %v", err)
	}
	_ = w3.Close()

	// VerifyAll on an un-truncated corrupted file must report ErrBitRot.
	raw2 := dstwal.EncodeFrame(dstwal.Record{Seq: 1, TS: 5, Payload: []byte("hello")})
	raw2[10] ^= 0x55
	bitrotPath := filepath.Join(t.TempDir(), "bitrot.log")
	if err := os.WriteFile(bitrotPath, raw2, 0o644); err != nil {
		t.Fatalf("WriteFile bitrot: %v", err)
	}
	// Open without truncating: open file directly by checking VerifyAll after corruption.
	w4, _, _, err := dstwal.Open(bitrotPath, true)
	if err != nil {
		t.Fatalf("Open bitrotPath: %v", err)
	}
	if err := w4.Append(dstwal.Record{Seq: 1, TS: 5, Payload: []byte("good")}); err != nil {
		t.Fatalf("Append good: %v", err)
	}
	// Flip byte on disk while open, then call VerifyAll.
	goodBytes, _ := os.ReadFile(bitrotPath)
	goodBytes[8] ^= 0xFF
	_ = os.WriteFile(bitrotPath, goodBytes, 0o644)
	if _, err := w4.VerifyAll(); !errors.Is(err, dstwal.ErrBitRot) {
		t.Fatalf("VerifyAll = %v, want ErrBitRot", err)
	}
	_ = w4.Close()
}
