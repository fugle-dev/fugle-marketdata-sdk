// ws_listener_handle_test.go - the WebSocketListener handle is not a pointer (#340).
//
// uniffi-bindgen-go v0.5.0 lowered the listener's handle-map key (1, 2, 3...)
// to an unsafe.Pointer. Held in a pointer slot on the Go stack, it made the
// runtime throw "invalid pointer found on stack" when the stack moved during
// the cgo call's argument evaluation, and checkptr reject it outright.
// scripts/patch-go-bindings.py, run by `make gen-go`, lowers it as uintptr_t.
//
// Run: CGO_ENABLED=1 go test -run ListenerHandle -short .
//      CGO_ENABLED=1 go test -run ListenerHandle -short -gcflags=-d=checkptr .

package marketdata_uniffi

import (
	"reflect"
	"runtime"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func TestListenerHandleIsNotAPointer(t *testing.T) {
	out := reflect.TypeOf(FfiConverterWebSocketListenerINSTANCE.Lower).Out(0)
	if out.Kind() == reflect.UnsafePointer {
		t.Fatalf("FfiConverterWebSocketListener.Lower returns %v; the handle must not be a pointer. "+
			"Regenerate with `make gen-go`, which runs scripts/patch-go-bindings.py", out)
	}
}

// stackFrame is large enough that a few dozen nested calls push the
// goroutine's stack past 64KB.
const stackFrame = 1024

// growStack recurses `depth` frames of stackFrame bytes and returns. The
// buffer is written and read so the compiler keeps each frame's array.
//
//go:noinline
func growStack(depth int) byte {
	var buf [stackFrame]byte
	buf[depth%stackFrame] = byte(depth)
	if depth > 0 {
		return growStack(depth-1) + buf[depth%stackFrame]
	}
	return buf[0]
}

func TestListenerHandleSurvivesStackMoves(t *testing.T) {
	const (
		workers  = 8
		duration = 2 * time.Second
		// 64 frames of 1KB is 64KB. The stack keeps that size after the
		// recursion returns but is mostly unused, so the GC below shrinks
		// (moves) it, often while the constructor's arguments are being
		// lowered: the window the bad handle needed.
		depth = 64
	)

	apiKey := "the-key"
	baseURL := "wss://127.0.0.1:1/ws"
	enabled := true
	stock, futopt := "v1.0", "v1.1"
	pem := []byte("not used")

	newClient := func() {
		client, err := WebSocketClientNewWithCredentials(
			CredentialsRecord{ApiKey: &apiKey},
			&mockListener{},
			WebSocketEndpointStock,
			&baseURL,
			&ReconnectConfigRecord{Enabled: &enabled, MaxAttempts: 1, InitialDelayMs: 100, MaxDelayMs: 1000},
			&HealthCheckConfigRecord{Enabled: &enabled, HeartbeatTimeoutMs: 35000},
			&TlsConfigRecord{RootCertPem: &pem},
			&StreamingVersionRecord{Stock: &stock, Futopt: &futopt},
			&MessageQueueConfigRecord{Overflow: MessageOverflowRecordDropNewest, Buffer: 16},
			&ConnectionConfigRecord{AuthTimeoutMs: 1000},
		)
		if err != nil {
			t.Errorf("WebSocketClientNewWithCredentials: %v", err)
			return
		}
		client.Destroy()
	}

	deadline := time.Now().Add(duration)
	stop := make(chan struct{})
	var gcDone sync.WaitGroup
	gcDone.Add(1)
	go func() {
		defer gcDone.Done()
		for {
			select {
			case <-stop:
				return
			default:
				runtime.GC()
			}
		}
	}()

	var rounds atomic.Int64
	var wg sync.WaitGroup
	for range workers {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for time.Now().Before(deadline) && !t.Failed() {
				growStack(depth)
				newClient()
				rounds.Add(1)
			}
		}()
	}
	wg.Wait()
	close(stop)
	gcDone.Wait()
	t.Logf("%d clients created and destroyed", rounds.Load())
}
