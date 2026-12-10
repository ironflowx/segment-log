package segmentlog

// TRANSPORT-UNKNOWN, TRANSPORT-RESTART, SERVER-STOP-REASON and the poison exit (testing.md,
// ADR 0058). Each one kills or loses a server process, so these run as code, not as conformance data.

import (
	"bytes"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"
)

// submit is one fully keyed append and what is known about its outcome.
type submit struct {
	records   []NewRecord
	positions []Position // nil while the outcome is unknown
}

func keyed(stream, key string, expected Expected, payload []byte) NewRecord {
	return NewRecord{Stream: []byte(stream), Expected: expected, Key: []byte(key), Payload: payload}
}

var empty = Expected{Empty: true}

func dial(t *testing.T, d logDir) *Client {
	t.Helper()
	c, err := Dial(d.network, d.address)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { c.Close() })
	return c
}

func positions(a Answer) []Position { return a.Positions }

// resolve replays every submit with its original keys, streams, payloads and expectations, and
// checks oracle check 4: an acknowledged submit returns its original positions with
// deduplicated set, and an unknown one either returns its survivors or appends anew. Then it
// reads the whole log and checks that each record appears once, at the position its replay gave.
func resolve(t *testing.T, c *Client, submits []submit) {
	t.Helper()
	want := map[string]Position{}
	count := 0
	for i, s := range submits {
		a, err := c.Do(Append(s.records))
		if err != nil || a.Status != 0 {
			t.Fatalf("replay of submit %d: %v %v", i, a.Status, err)
		}
		if s.positions != nil && (!a.Deduplicated || !slices.Equal(a.Positions, s.positions)) {
			t.Fatalf("acknowledged submit %d replayed as %+v, want %v deduplicated", i, a, s.positions)
		}
		for j, r := range s.records {
			want[string(r.Key)] = a.Positions[j]
		}
		count += len(s.records)
	}
	var records []Record
	for {
		a, err := c.Do(Read(uint64(len(records)), 1000))
		if err != nil || a.Status != 0 {
			t.Fatalf("read: %v %v", a.Status, err)
		}
		if len(a.Records) == 0 {
			break
		}
		records = append(records, a.Records...)
	}
	if len(records) != count {
		t.Fatalf("the log holds %d records, want %d", len(records), count)
	}
	for _, r := range records {
		p, ok := want[string(r.Key)]
		if !ok || p != (Position{r.Offset, r.Revision}) {
			t.Fatalf("record %+v, want position %+v", r, p)
		}
	}
}

// TRANSPORT-UNKNOWN: a connection that closes after a request and before its answer is an
// unknown outcome, never a rejection.
func TestTransportUnknown(t *testing.T) {
	d := newLogDir(t)
	// A long linger holds the group, so the kill lands before any answer.
	cmd := d.start(t, "", "--linger-us", "5000000")
	c := dial(t, d)
	s := submit{records: []NewRecord{keyed("s", "k", empty, []byte("p"))}}
	if err := c.Send(Append(s.records)); err != nil {
		t.Fatal(err)
	}
	time.Sleep(100 * time.Millisecond)
	cmd.Process.Kill()
	cmd.Wait()
	if _, err := c.Receive(); !errors.Is(err, ErrUnknown) {
		t.Fatalf("receive after the server died: %v, want ErrUnknown", err)
	}
	d.start(t, "")
	resolve(t, dial(t, d), []submit{s})
}

// TRANSPORT-RESTART: after SIGKILL and a restart on the same directory, the client resolves its
// fully keyed unknown outcomes by retry.
func TestTransportRestart(t *testing.T) {
	d := newLogDir(t)
	cmd := d.start(t, "")
	c := dial(t, d)
	var submits []submit
	for i := range 300 {
		payload := []byte(fmt.Sprint("payload ", i))
		if i%3 == 2 {
			stream := fmt.Sprint("m", i)
			submits = append(submits, submit{records: []NewRecord{
				keyed(stream, fmt.Sprint("k", i, "a"), empty, payload),
				keyed(stream, fmt.Sprint("k", i, "b"), Expected{Revision: 0}, payload),
			}})
		} else {
			submits = append(submits, submit{records: []NewRecord{keyed(fmt.Sprint("s", i), fmt.Sprint("k", i), empty, payload)}})
		}
	}
	go func() {
		for _, s := range submits {
			if c.Send(Append(s.records)) != nil {
				return // the server is gone; the rest stay unknown
			}
		}
	}()
	for i := range submits {
		if i == 100 {
			cmd.Process.Kill()
			cmd.Wait()
		}
		a, err := c.Receive()
		if errors.Is(err, ErrUnknown) {
			break
		}
		if err != nil || a.Status != 0 {
			t.Fatalf("submit %d: %v %v", i, a.Status, err)
		}
		submits[i].positions = a.Positions
	}
	known := 0
	for _, s := range submits {
		if s.positions != nil {
			known++
		}
	}
	if known < 100 || known == len(submits) {
		t.Fatalf("%d of %d outcomes known; the kill should land mid-stream", known, len(submits))
	}
	d.start(t, "")
	resolve(t, dial(t, d), submits)
}

// A poisoned writer answers the request in flight, then the server exits with status 2. A
// restart on the same directory recovers, and the keyed retry resolves.
func TestPoisonExit(t *testing.T) {
	d := newLogDir(t)
	// The core never preallocates a segment, so a small file-size limit fails a later write with
	// EFBIG. Ignoring SIGXFSZ, which the server inherits, turns the signal into that error.
	cmd := d.start(t, `ulimit -f 16; trap "" XFSZ`)
	c := dial(t, d)
	payload := bytes.Repeat([]byte("x"), 1000)
	var submits []submit
	var failed Answer
	for i := range 100 {
		s := submit{records: []NewRecord{keyed(fmt.Sprint("s", i), fmt.Sprint("k", i), empty, payload)}}
		a, err := c.Do(Append(s.records))
		if err != nil {
			t.Fatalf("submit %d: %v", i, err)
		}
		if a.Status == 0 {
			s.positions = a.Positions
		}
		submits = append(submits, s)
		if a.Status != 0 {
			failed = a
			break
		}
	}
	if failed.Status.String() != "Indeterminate" {
		t.Fatalf("first failed append: %v, want Indeterminate", failed.Status)
	}
	if !c.Closed() {
		t.Fatal("the server kept the connection open after the writer was poisoned")
	}
	err := cmd.Wait()
	var exit *exec.ExitError
	if !errors.As(err, &exit) || exit.ExitCode() != 2 {
		t.Fatalf("server exit: %v, want status 2", err)
	}
	checkStopLines(t, stderrOf(cmd), "stopping: the writer is poisoned: Group: File too large (os error 27)")
	d.start(t, "")
	resolve(t, dial(t, d), submits)
}

func stderrOf(cmd *exec.Cmd) string { return cmd.Stderr.(*bytes.Buffer).String() }

// checkStopLines checks every line that a server printed after it listened.
func checkStopLines(t *testing.T, stderr string, want ...string) {
	t.Helper()
	const prefix = "segment-log-server: "
	lines := strings.Split(strings.TrimSpace(stderr), "\n")[1:]
	if got := strings.Join(lines, "\n"); got != prefix+strings.Join(want, "\n"+prefix) {
		t.Fatalf("the server printed %q, want %q", got, want)
	}
}

// A client that leaves before its answer does not hide the failure of its append: the server still
// stops with status 2. The large unread answer fails the server's write while the append waits.
func TestPoisonAfterTheClientLeft(t *testing.T) {
	d := newLogDir(t)
	// The first append fits and the second does not, whether the shell's unit is 512 or 1,024 bytes.
	cmd := d.start(t, `ulimit -f 1450; trap "" XFSZ`, "--linger-us", "500000")
	c := dial(t, d)
	if a, err := c.Do(Append([]NewRecord{keyed("s", "k", empty, bytes.Repeat([]byte("x"), 640*1024))})); err != nil || a.Status != 0 {
		t.Fatalf("append: %v %v", a.Status, err)
	}
	if err := c.Send(Read(0, 1)); err != nil {
		t.Fatal(err)
	}
	if err := c.Send(Append([]NewRecord{keyed("s", "k2", Expected{Revision: 0}, bytes.Repeat([]byte("y"), 1000*1024))})); err != nil {
		t.Fatal(err)
	}
	c.Close()
	if code := exitStatus(t, cmd); code != 2 {
		t.Fatalf("exit status %d, want 2", code)
	}
	checkStopLines(t, stderrOf(cmd), "stopping: the writer is poisoned: Group: File too large (os error 27)")
}

func exitStatus(t *testing.T, cmd *exec.Cmd) int {
	t.Helper()
	done := make(chan error, 1)
	go func() { done <- cmd.Wait() }()
	select {
	case err := <-done:
		var exit *exec.ExitError
		if errors.As(err, &exit) {
			return exit.ExitCode()
		}
		if err != nil {
			t.Fatal(err)
		}
		return 0
	case <-time.After(10 * time.Second):
		cmd.Process.Kill()
		<-done // A second Wait beside this one, as in start's cleanup, can block forever.
		t.Fatal("the server did not exit")
		return -1
	}
}

// A seal ends the server: the sealing client gets its answer, every connection closes, and the
// process exits 0. A restart opens the sealed log: appends get Sealed, and reads still work.
func TestSealExit(t *testing.T) {
	d := newLogDir(t)
	cmd := d.start(t, "")
	sealer, other := dial(t, d), dial(t, d)
	if a, err := sealer.Do(Append([]NewRecord{keyed("s", "k", empty, []byte("p"))})); err != nil || a.Status != 0 {
		t.Fatalf("append: %v %v", a.Status, err)
	}
	if a, err := sealer.Do(Seal()); err != nil || a.Status != 0 {
		t.Fatalf("seal: %v %v", a.Status, err)
	}
	if !sealer.Closed() || !other.Closed() {
		t.Fatal("a connection stayed open after the seal")
	}
	if code := exitStatus(t, cmd); code != 0 {
		t.Fatalf("exit status %d after a seal, want 0", code)
	}
	checkStopLines(t, stderrOf(cmd), "stopping: the log is sealed")
	d.start(t, "")
	c := dial(t, d)
	if a, _ := c.Do(Append([]NewRecord{keyed("s", "k2", Expected{Revision: 0}, []byte("q"))})); a.Status.String() != "Sealed" {
		t.Fatalf("append to a sealed log: %v, want Sealed", a.Status)
	}
	if a, _ := c.Do(Read(0, 10)); a.Status != 0 || len(a.Records) != 1 {
		t.Fatalf("read of the sealed log: %+v", a)
	}
}

// SIGTERM stops the server without sealing: the append it had read is answered, and the process
// exits 0. A restart takes appends again.
func TestSignalStop(t *testing.T) {
	d := newLogDir(t)
	// The linger holds the append in its group while the signal arrives.
	cmd := d.start(t, "", "--linger-us", "500000")
	c := dial(t, d)
	if err := c.Send(Append([]NewRecord{keyed("s", "k", empty, []byte("p"))})); err != nil {
		t.Fatal(err)
	}
	time.Sleep(100 * time.Millisecond)
	cmd.Process.Signal(syscall.SIGTERM)
	if a, err := c.Receive(); err != nil || a.Status != 0 {
		t.Fatalf("the append read before SIGTERM: %v %v, want an answer", a.Status, err)
	}
	if !c.Closed() {
		t.Fatal("the connection stayed open after SIGTERM")
	}
	if code := exitStatus(t, cmd); code != 0 {
		t.Fatalf("exit status %d after SIGTERM, want 0", code)
	}
	checkStopLines(t, stderrOf(cmd), "stopping: SIGTERM")
	d.start(t, "")
	c = dial(t, d)
	if a, _ := c.Do(Append([]NewRecord{keyed("s", "k2", Expected{Revision: 0}, []byte("q"))})); a.Status != 0 {
		t.Fatalf("append after a restart from SIGTERM: %v, want Ok, so the log was not sealed", a.Status)
	}
}

// The append that a stopping server still answers poisons the writer. The signal decided the stop, so
// the exit status stays 0, and a second line gives the failure.
func TestPoisonWhileStopping(t *testing.T) {
	d := newLogDir(t)
	cmd := d.start(t, `ulimit -f 16; trap "" XFSZ`, "--linger-us", "500000")
	c := dial(t, d)
	payload := bytes.Repeat([]byte("x"), 64*1024)
	if err := c.Send(Append([]NewRecord{keyed("s", "k", empty, payload)})); err != nil {
		t.Fatal(err)
	}
	time.Sleep(100 * time.Millisecond)
	cmd.Process.Signal(syscall.SIGTERM)
	if a, err := c.Receive(); err != nil || a.Status.String() != "Indeterminate" {
		t.Fatalf("the append read before SIGTERM: %v %v, want Indeterminate", a.Status, err)
	}
	if code := exitStatus(t, cmd); code != 0 {
		t.Fatalf("exit status %d after SIGTERM, want 0", code)
	}
	checkStopLines(t, stderrOf(cmd), "stopping: SIGTERM",
		"the writer is also poisoned: Group: File too large (os error 27)")
}

// Clients that read no answer hold a stopping server for the drain limit and no longer. The server
// gives its reason before that wait, and then says how many connections it left.
func TestDrainLimit(t *testing.T) {
	d := newLogDir(t)
	file := filepath.Join(d.dir, "stderr")
	cmd := d.start(t, fmt.Sprintf("exec 2>%q", file))
	printed := func() string {
		data, err := os.ReadFile(file)
		if err != nil {
			t.Fatal(err)
		}
		return string(data)
	}
	c, other := dial(t, d), dial(t, d)
	payload := bytes.Repeat([]byte("x"), 1000*1000)
	if a, err := c.Do(Append([]NewRecord{keyed("s", "k", empty, payload)})); err != nil || a.Status != 0 {
		t.Fatalf("append: %v %v", a.Status, err)
	}
	for range 4 {
		for _, c := range []*Client{c, other} {
			if err := c.Send(Read(0, 1)); err != nil {
				t.Fatal(err)
			}
		}
	}
	time.Sleep(100 * time.Millisecond)
	cmd.Process.Signal(syscall.SIGINT)
	time.Sleep(time.Second)
	checkStopLines(t, printed(), "stopping: SIGINT")
	if code := exitStatus(t, cmd); code != 0 {
		t.Fatalf("exit status %d after SIGINT, want 0", code)
	}
	checkStopLines(t, printed(), "stopping: SIGINT",
		"2 connections still open after 5 s, exiting without them")
}

// A server stops with the status of its reason when its stderr takes no line: the reader of the pipe
// is gone, or it holds the pipe open, full, and does not read.
func TestStopWhenStderrTakesNoLine(t *testing.T) {
	for _, full := range []bool{false, true} {
		t.Run(fmt.Sprintf("full=%v", full), func(t *testing.T) {
			d := newLogDir(t)
			pipe := filepath.Join(d.dir, "stderr")
			if err := syscall.Mkfifo(pipe, 0o600); err != nil {
				t.Fatal(err)
			}
			open := func(mode int) int {
				fd, err := syscall.Open(pipe, mode|syscall.O_NONBLOCK, 0)
				if err != nil {
					t.Fatal(err)
				}
				return fd
			}
			reader := open(syscall.O_RDONLY)
			cmd := d.start(t, fmt.Sprintf("exec 2>%q", pipe))
			if full {
				defer syscall.Close(reader)
				writer := open(syscall.O_WRONLY)
				defer syscall.Close(writer)
				for {
					if _, err := syscall.Write(writer, []byte("x")); err == syscall.EAGAIN {
						break
					} else if err != nil {
						t.Fatal(err)
					}
				}
			} else {
				syscall.Close(reader)
			}
			cmd.Process.Signal(syscall.SIGTERM)
			if code := exitStatus(t, cmd); code != 0 {
				t.Fatalf("exit status %d after SIGTERM, want 0", code)
			}
		})
	}
}

// TRANSPORT-DIAL-BURST: the PRD's 1,000 callers dial at once, as a pool does at start, and all
// stay open together. A vsock listener refuses connections beyond its accept backlog, and a
// server out of descriptors drops them, so every one must still get through Hello and one append.
func TestDialBurst(t *testing.T) {
	const callers = 1000
	if runtime.GOOS == "darwin" {
		t.Skip("macOS caps every accept backlog at kern.ipc.somaxconn, 128 by default")
	}
	d := newLogDir(t)
	// No ulimit here: the server raises its own descriptor limit to cover --max-connections.
	d.start(t, "", "--max-connections", fmt.Sprint(callers))
	errs := make(chan error, callers)
	var dialed sync.WaitGroup // every connection stays open until all are dialed
	dialed.Add(callers)
	for i := range callers {
		go func() {
			c, err := Dial(d.network, d.address)
			dialed.Done()
			if err != nil {
				errs <- fmt.Errorf("caller %d: dial: %w", i, err)
				return
			}
			defer c.Close()
			dialed.Wait()
			a, err := c.Do(Append([]NewRecord{keyed(fmt.Sprint("s", i), fmt.Sprint("k", i), empty, []byte("burst"))}))
			if err == nil && a.Status != 0 {
				err = fmt.Errorf("status %v", a.Status)
			}
			if err != nil {
				err = fmt.Errorf("caller %d: append: %w", i, err)
			}
			errs <- err
		}()
	}
	failed := 0
	for range callers {
		if err := <-errs; err != nil {
			if failed < 5 {
				t.Error(err)
			}
			failed++
		}
	}
	if failed > 0 {
		t.Fatalf("%d of %d callers failed", failed, callers)
	}
}

// TRANSPORT-DIAL-SIGNALS: a dial that signals interrupt still connects. The runtime handles
// SIGURG itself, so a stream of them lands on whichever thread is blocked in a dial without
// stopping the test (issue 187).
func TestDialSignals(t *testing.T) {
	const dialers, dials = 8, 200
	d := newLogDir(t)
	// A cap no run can reach, so a close the server has not yet seen never refuses a dial.
	d.start(t, "", "--max-connections", fmt.Sprint(dialers*dials))
	stop := make(chan struct{})
	var signaled sync.WaitGroup
	signaled.Add(1)
	go func() {
		defer signaled.Done()
		for {
			select {
			case <-stop:
				return
			default:
				syscall.Kill(os.Getpid(), syscall.SIGURG)
				runtime.Gosched() // keep the storm from starving the dialers and the server of a core
			}
		}
	}()
	errs := make(chan error, dialers)
	for g := range dialers {
		go func() {
			for i := range dials {
				c, err := Dial(d.network, d.address)
				if err != nil {
					errs <- fmt.Errorf("dialer %d, dial %d: %w", g, i, err)
					return
				}
				c.Close()
			}
			errs <- nil
		}()
	}
	defer func() { close(stop); signaled.Wait() }()
	deadline := time.After(time.Minute) // a hung dial fails here, not at go test's timeout
	for range dialers {
		select {
		case err := <-errs:
			if err != nil {
				t.Error(err)
			}
		case <-deadline:
			t.Fatal("dials still running after a minute")
		}
	}
}

// TRANSPORT-THREAD-EXHAUSTION: a connection that the server cannot start threads for is closed,
// and the server keeps accepting. A 256 MiB guest's threads-max runs out under the burst of
// TRANSPORT-DIAL-BURST, so only the Firecracker transport can cause it.
func TestThreadExhaustion(t *testing.T) {
	if os.Getenv("SEGMENT_LOG_TRANSPORT") != "firecracker" {
		t.Skip("needs a guest small enough for a burst to exhaust its threads")
	}
	const callers = 1000
	d := newLogDir(t)
	d.start(t, "export M7_MEM_MIB=256", "--max-connections", fmt.Sprint(callers))
	var wg sync.WaitGroup
	var mu sync.Mutex
	var conns []*Client
	for range callers {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if c, err := Dial(d.network, d.address); err == nil {
				mu.Lock()
				conns = append(conns, c)
				mu.Unlock()
			}
		}()
	}
	wg.Wait()
	if len(conns) == callers {
		t.Fatal("every connection started, so the guest's threads never ran out and the case shows nothing")
	}
	for _, c := range conns {
		c.Close()
	}
	var err error
	for deadline := time.Now().Add(10 * time.Second); time.Now().Before(deadline); time.Sleep(200 * time.Millisecond) {
		var c *Client
		if c, err = Dial(d.network, d.address); err == nil {
			c.Close()
			return
		}
	}
	t.Fatalf("%d of %d connections started, and after they closed a new one failed: %v", len(conns), callers, err)
}
