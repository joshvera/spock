// Package dstwal implements a CRC32-framed Write-Ahead Log (WAL) using only
// the Go standard library. It compiles identically for native Go and WASI
// (GOOS=wasip1 GOARCH=wasm) so the exact same implementation can be tested
// under spock-dst-wasm fault injection.
package dstwal

import (
	"encoding/binary"
	"errors"
	"fmt"
	"hash/crc32"
	"io"
	"os"
)

const (
	frameMagic      = "SWAL"
	frameHeaderSize = 4 + 8 + 8 + 4 // magic(4) + seq(8) + ts(8) + payloadLen(4)
	frameCRCSize    = 4
	maxPayloadBytes = 64 * 1024
)

// ErrBitRot is returned by VerifyAll when an on-disk frame fails magic,
// length, or CRC32 validation.
var ErrBitRot = errors.New("dstwal: checksum mismatch (bit-rot detected)")

// Record represents a single committed WAL entry.
type Record struct {
	Seq     uint64
	TS      int64
	Payload []byte
}

// WAL is an append-only CRC32-framed write-ahead log backed by a regular file.
type WAL struct {
	path   string
	fsync  bool
	file   *os.File
	offset int64
}

// Open opens (or creates) a WAL at path and runs crash recovery to truncate
// any torn tail from a prior crash or partial write.
func Open(path string, fsync bool) (*WAL, int, int64, error) {
	f, err := os.OpenFile(path, os.O_RDWR|os.O_CREATE, 0o644)
	if err != nil {
		return nil, 0, 0, fmt.Errorf("dstwal: open %s: %w", path, err)
	}
	w := &WAL{
		path:  path,
		fsync: fsync,
		file:  f,
	}
	count, lastTS, err := w.Recover()
	if err != nil {
		_ = f.Close()
		return nil, 0, 0, err
	}
	return w, count, lastTS, nil
}

// Close closes the underlying file handle.
func (w *WAL) Close() error {
	if w.file == nil {
		return nil
	}
	err := w.file.Close()
	w.file = nil
	return err
}

// Size returns the current logical offset (valid bytes) of the WAL.
func (w *WAL) Size() uint64 {
	if w.offset < 0 {
		return 0
	}
	return uint64(w.offset)
}

// EncodeFrame serializes a Record into a CRC32-protected binary frame.
func EncodeFrame(rec Record) []byte {
	total := frameHeaderSize + len(rec.Payload) + frameCRCSize
	buf := make([]byte, total)
	copy(buf[0:4], frameMagic)
	binary.LittleEndian.PutUint64(buf[4:12], rec.Seq)
	binary.LittleEndian.PutUint64(buf[12:20], uint64(rec.TS))
	binary.LittleEndian.PutUint32(buf[20:24], uint32(len(rec.Payload)))
	copy(buf[24:24+len(rec.Payload)], rec.Payload)
	sum := crc32.ChecksumIEEE(buf[:total-frameCRCSize])
	binary.LittleEndian.PutUint32(buf[total-frameCRCSize:], sum)
	return buf
}

// Append writes a single framed record at the current tail and fsyncs it when
// durability (fsync) is enabled. On write failure the WAL offset is NOT
// advanced; callers should call Recover to truncate any partial tail.
func (w *WAL) Append(rec Record) error {
	frame := EncodeFrame(rec)
	if _, err := w.file.Seek(w.offset, io.SeekStart); err != nil {
		return err
	}
	n, err := w.file.Write(frame)
	if err != nil {
		return err
	}
	if n != len(frame) {
		return io.ErrShortWrite
	}
	if w.fsync {
		if err := w.file.Sync(); err != nil {
			return err
		}
	}
	w.offset += int64(len(frame))
	return nil
}

// Recover scans the file from byte 0, counts all intact CRC32-verified frames,
// and truncates any incomplete or corrupted tail left by a torn write.
func (w *WAL) Recover() (count int, lastTS int64, err error) {
	if _, err := w.file.Seek(0, io.SeekStart); err != nil {
		return 0, 0, err
	}
	data, err := io.ReadAll(w.file)
	if err != nil {
		return 0, 0, err
	}

	pos := 0
	for pos < len(data) {
		ts, nextPos, ok := parseFrame(data, pos)
		if !ok {
			break
		}
		count++
		lastTS = ts
		pos = nextPos
	}

	if pos != len(data) {
		if err := w.file.Truncate(int64(pos)); err != nil {
			return 0, 0, err
		}
		if w.fsync {
			if err := w.file.Sync(); err != nil {
				return 0, 0, err
			}
		}
	}
	w.offset = int64(pos)
	if _, err := w.file.Seek(w.offset, io.SeekStart); err != nil {
		return 0, 0, err
	}
	return count, lastTS, nil
}

// VerifyAll validates every byte currently stored in the WAL file without
// truncating. Returns ErrBitRot if any frame is corrupt or truncated.
func (w *WAL) VerifyAll() (int, error) {
	if _, err := w.file.Seek(0, io.SeekStart); err != nil {
		return 0, err
	}
	data, err := io.ReadAll(w.file)
	if err != nil {
		return 0, err
	}
	pos := 0
	count := 0
	for pos < len(data) {
		_, nextPos, ok := parseFrame(data, pos)
		if !ok {
			return count, ErrBitRot
		}
		count++
		pos = nextPos
	}
	if _, err := w.file.Seek(w.offset, io.SeekStart); err != nil {
		return count, err
	}
	return count, nil
}

func parseFrame(data []byte, pos int) (ts int64, nextPos int, ok bool) {
	if len(data)-pos < frameHeaderSize+frameCRCSize {
		return 0, pos, false
	}
	if string(data[pos:pos+4]) != frameMagic {
		return 0, pos, false
	}
	ts = int64(binary.LittleEndian.Uint64(data[pos+12 : pos+20]))
	payloadLen := int(binary.LittleEndian.Uint32(data[pos+20 : pos+24]))
	if payloadLen < 0 || payloadLen > maxPayloadBytes {
		return 0, pos, false
	}
	frameLen := frameHeaderSize + payloadLen + frameCRCSize
	if len(data)-pos < frameLen {
		return 0, pos, false
	}
	frame := data[pos : pos+frameLen]
	wantCRC := binary.LittleEndian.Uint32(frame[frameLen-frameCRCSize:])
	gotCRC := crc32.ChecksumIEEE(frame[:frameLen-frameCRCSize])
	if gotCRC != wantCRC {
		return 0, pos, false
	}
	return ts, pos + frameLen, true
}
