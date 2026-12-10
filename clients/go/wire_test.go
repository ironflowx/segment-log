package segmentlog

// Checks the client against conformance/wire-v2.txt, the golden bytes written from protocol.md that
// the Rust server tests check too. The client encodes requests and decodes answers, so it checks
// those directions; the server checks the others.

import (
	"bufio"
	"bytes"
	"encoding/binary"
	"encoding/hex"
	"errors"
	"math"
	"os"
	"reflect"
	"runtime"
	"slices"
	"strings"
	"testing"
)

func vectors(t *testing.T) (names []string, wire map[string][]byte) {
	t.Helper()
	data, err := os.ReadFile("../../conformance/wire-v2.txt")
	if err != nil {
		t.Fatal(err)
	}
	wire = map[string][]byte{}
	for _, line := range strings.Split(string(data), "\n") {
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		name, digits, ok := strings.Cut(line, ":")
		b, err := hex.DecodeString(strings.ReplaceAll(digits, " ", ""))
		if !ok || err != nil {
			t.Fatalf("wire-v2.txt line %q: %v", line, err)
		}
		names = append(names, name)
		wire[name] = b
	}
	return names, wire
}

func u64(v uint64) *uint64 { return &v }

func TestWireVectors(t *testing.T) {
	names, wire := vectors(t)
	requests := map[string]Request{
		"hello": Hello(2, 2),
		"append": Append([]NewRecord{
			{Stream: []byte("s"), Expected: Expected{Empty: true}, Payload: []byte("p")},
			{Stream: []byte("t"), Expected: Expected{Revision: 7}, Key: []byte("k"), Payload: []byte{}},
		}),
		"read":        Read(3, 9),
		"watermark":   Watermark(),
		"stream-head": StreamHead([]byte("orders")),
		"seal":        Seal(),
	}
	answers := map[string]Answer{
		"hello-ok":      {Kind: 0x81, Version: 2, FrameCap: 65536},
		"append-ok":     {Kind: 0x82, Deduplicated: true, Positions: []Position{{5, 2}}},
		"append-ok-two": {Kind: 0x82, Positions: []Position{{5, 2}, {6, 0}}},
		"read-ok-two": {Kind: 0x83, Records: []Record{
			{Offset: 1, Revision: 0, Stream: []byte("s"), Key: []byte("k"), Payload: []byte("pp")},
			{Offset: 2, Revision: 1, Stream: []byte("s"), Payload: []byte("q")},
		}},
		"read-empty":            {Kind: 0x83},
		"too-large":             {Kind: 0x82, Status: 2},
		"sealed":                {Kind: 0x82, Status: 4},
		"poisoned":              {Kind: 0x82, Status: 5},
		"exhausted":             {Kind: 0x82, Status: 6},
		"partial-retry":         {Kind: 0x82, Status: 9},
		"indeterminate":         {Kind: 0x82, Status: 10},
		"poisoned-before-write": {Kind: 0x82, Status: 11},
		"read-ok":               {Kind: 0x83, Records: []Record{{Offset: 1, Revision: 0, Stream: []byte("s"), Key: []byte("k"), Payload: []byte("pp")}}},
		"watermark-ok":          {Kind: 0x84, Watermark: 9},
		"stream-head-present":   {Kind: 0x85, Head: &Head{Revision: 3, Offset: 4}},
		"stream-head-absent":    {Kind: 0x85},
		"seal-ok":               {Kind: 0x86},
		"full":                  {Kind: 0x82, Status: 1},
		"invalid":               {Kind: 0x82, Status: 3, Reason: "ab"},
		"wrong-revision":        {Kind: 0x82, Status: 7, Index: 2, Actual: u64(6)},
		"wrong-revision-none":   {Kind: 0x82, Status: 7, Index: 0},
		"key-conflict":          {Kind: 0x82, Status: 8, Index: 3},
		"corrupt":               {Kind: 0x83, Status: 12, Segment: 1, Position: 64},
		"io":                    {Kind: 0x83, Status: 13, IoKind: "Other"},
		"unsupported-version":   {Kind: 0x81, Status: 15, MinVersion: 2, MaxVersion: 2},
		"malformed":             {Kind: 0x80, Status: 14},
	}
	// The status names from protocol.md's table. The numbers above come straight off the wire,
	// so only these catch a wrong entry in the client's name table.
	statusOf := map[string]string{
		"full": "Full", "too-large": "TooLarge", "invalid": "Invalid", "sealed": "Sealed",
		"poisoned": "Poisoned", "exhausted": "Exhausted", "wrong-revision": "WrongRevision",
		"wrong-revision-none": "WrongRevision", "key-conflict": "KeyConflict",
		"partial-retry": "PartialRetry", "indeterminate": "Indeterminate",
		"poisoned-before-write": "PoisonedBeforeWrite", "corrupt": "Corrupt", "io": "Io",
		"malformed": "Malformed", "unsupported-version": "UnsupportedVersion",
	}
	for name, want := range answers {
		got := want.Status.String()
		if want.Status == 0 {
			got = ""
		}
		if got != statusOf[name] {
			t.Errorf("%s: status %d is named %q, want %q", name, want.Status, got, statusOf[name])
		}
	}
	var checked []string
	for _, name := range names {
		b := wire[name]
		if r, ok := requests[name]; ok {
			if !bytes.Equal(r, b) {
				t.Errorf("%s: encoded %x, want %x", name, []byte(r), b)
			}
		} else if want, ok := answers[name]; ok {
			got, err := decode(b[4], b[headerLen:])
			if err != nil || !reflect.DeepEqual(got, want) {
				t.Errorf("%s: decoded %+v (%v), want %+v", name, got, err, want)
			}
		} else {
			t.Errorf("%s: no check for this vector", name)
		}
		checked = append(checked, name)
	}
	for name := range requests {
		if !slices.Contains(checked, name) {
			t.Errorf("request check %s has no vector", name)
		}
	}
	for name := range answers {
		if !slices.Contains(checked, name) {
			t.Errorf("answer check %s has no vector", name)
		}
	}
}

// recordedConn keeps what the client writes, and answers with fixed bytes.
type recordedConn struct {
	bytes.Reader
	written []byte
}

func (c *recordedConn) Write(b []byte) (int, error) {
	c.written = append(c.written, b...)
	return len(b), nil
}
func (c *recordedConn) Close() error { return nil }

func recorded(answer []byte) (*Client, *recordedConn) {
	conn := &recordedConn{Reader: *bytes.NewReader(answer)}
	return &Client{conn: conn, reader: bufio.NewReader(conn)}, conn
}

// Given a stream id or a key of 65,536 bytes, one more than its length field can hold
// When it is sent in an Append by a Client or a Pool
// Then the send fails, and not one byte of the request is written
// Given 65,535 bytes
// Then it is sent whole
func TestOversizedLengthsAreNeverSent(t *testing.T) {
	requests := func(n int) map[string]Request {
		long := bytes.Repeat([]byte("a"), n)
		return map[string]Request{
			"stream": Append([]NewRecord{{Stream: long}}),
			"key":    Append([]NewRecord{{Stream: []byte("s"), Key: long}}),
			"later":  Append([]NewRecord{{Stream: []byte("s")}, {Stream: long}}),
		}
	}
	for name, r := range requests(math.MaxUint16 + 1) {
		c, conn := recorded(nil)
		if err := c.Send(r); !errors.Is(err, errTooLong) {
			t.Errorf("%s: Send returned %v, want a refusal", name, err)
		}
		if _, err := c.Do(r); !errors.Is(err, errTooLong) {
			t.Errorf("%s: Do returned %v, want a refusal", name, err)
		}
		if len(conn.written) != 0 {
			t.Errorf("%s: wrote %d bytes", name, len(conn.written))
		}
		p := &Pool{}
		if res := <-p.send(r); !errors.Is(res.err, errTooLong) {
			t.Errorf("%s: the pool returned %v, want a refusal", name, res.err)
		}
	}
	for name, r := range requests(math.MaxUint16) {
		c, conn := recorded(nil)
		if err := c.Send(r); err != nil || !bytes.Equal(conn.written, r) || len(r) < math.MaxUint16 {
			t.Errorf("%s: sent %d of %d bytes (%v)", name, len(conn.written), len(r), err)
		}
	}
}

// allocated is how many bytes f allocates.
func allocated(f func()) uint64 {
	var before, after runtime.MemStats
	runtime.ReadMemStats(&before)
	f()
	runtime.ReadMemStats(&after)
	return after.TotalAlloc - before.TotalAlloc
}

// Given a server whose frame cap is 2 MiB
// When an answer's header names a body longer than 16 MiB and a header
// Then Receive fails without allocating that body
// When a Read answer of the longest length holds one record, which passes the frame cap
// Then Receive returns that record whole
func TestAnswerLengthIsBounded(t *testing.T) {
	const longest = 16*1024*1024 + 8
	header := func(kind byte, n uint32) []byte {
		return append(binary.LittleEndian.AppendUint32(nil, n), kind|answerBit, 0, 0, 0)
	}
	for _, n := range []uint32{longest + 1, math.MaxUint32} {
		c, _ := recorded(header(KindSeal, n))
		var err error
		size := allocated(func() { _, err = c.Receive() })
		if err == nil || !strings.Contains(err.Error(), "passes the limit") {
			t.Errorf("%d: Receive returned %v, want a refusal", n, err)
		}
		if size > 1<<20 {
			t.Errorf("%d: allocated %d bytes", n, size)
		}
	}
	// Status and count, then the record's offset, revision and lengths, and its one-byte stream id.
	payload := bytes.Repeat([]byte{0x5a}, longest-6-24-1)
	body := []byte{0, 0, 1, 0, 0, 0}
	body = append(body, make([]byte, 16)...)
	body = append(body, 1, 0, 0, 0)
	body = binary.LittleEndian.AppendUint32(body, uint32(len(payload)))
	body = append(append(body, 's'), payload...)
	c, _ := recorded(append(header(KindRead, uint32(len(body))), body...))
	c.FrameCap = 2 << 20
	a, err := c.Receive()
	if err != nil || len(body) != longest || len(a.Records) != 1 || !bytes.Equal(a.Records[0].Payload, payload) {
		t.Errorf("an answer of %d bytes: %d records, %v", len(body), len(a.Records), err)
	}
}

// Given a golden answer cut short at each byte, or a record whose lengths pass the answer's end
// When the client decodes it
// Then it fails as a short answer, and does not allocate what the length names
func TestShortAnswersFailWithoutAllocating(t *testing.T) {
	short := func(err error) bool { return err != nil && err.Error() == "short answer" }
	names, wire := vectors(t)
	for _, name := range names {
		b := wire[name]
		if b[4]&answerBit == 0 {
			continue
		}
		for end := range len(b) - headerLen {
			if a, err := decode(b[4], b[headerLen:headerLen+end]); !short(err) {
				t.Errorf("%s cut to %d bytes decoded as %+v (%v)", name, end, a, err)
			}
		}
	}
	body := bytes.Clone(wire["read-ok"][headerLen:])
	// Status, count, offset and revision, stream and key lengths, then the payload length.
	binary.LittleEndian.PutUint32(body[2+4+16+4:], math.MaxUint32)
	var err error
	if size := allocated(func() { _, err = decode(KindRead|answerBit, body) }); !short(err) || size > 1<<20 {
		t.Errorf("a payload length past the answer: %v, %d bytes allocated", err, size)
	}
}
