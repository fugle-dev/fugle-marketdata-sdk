// listener_guard.go - keeps a panic in a caller's listener from ending the process.
//
// Core calls the listener from its own threads through cgo. A panic that
// unwinds through a cgo callback cannot be recovered by anyone further up and
// ends the whole process. guardedListener recovers it at the boundary and
// reports it to the listener's own OnError as code 3004 CALLBACK_FAILED, the
// same contract as the C#, Java and Rust bindings: the event that panicked is
// lost, later events are delivered as usual.
//
// Reports are throttled (see reportThrottle): the first panic is reported at
// once, later ones at most once a second, each carrying how many panics it
// covers. An OnError that itself panics is only logged: it is never reported
// back to OnError, so there is no recursion and no flood.

package marketdata_uniffi

import (
	"fmt"
	"log"
	"sync"
	"time"
)

// errCodeCallbackFailed is core's CALLBACK_FAILED (core/src/errors.rs): a
// listener callback panicked or threw.
const errCodeCallbackFailed int32 = 3004

// reportInterval is the minimum spacing between two throttled reports.
const reportInterval = time.Second

// throttleEpoch anchors the default clock; time.Since uses the monotonic
// reading, so wall-clock adjustments do not matter.
var throttleEpoch = time.Now()

// reportThrottle counts occurrences and decides when they are due to be
// reported. The first one is reported at once; later ones at most once per
// reportInterval, each report carrying how many occurred since the previous
// one (including itself). Mirrors the C# ReportThrottle and the core's
// ReportThrottle. Safe for concurrent use.
type reportThrottle struct {
	now        func() time.Duration
	mu         sync.Mutex
	pending    uint64
	hasReport  bool
	lastReport time.Duration
}

func newReportThrottle() *reportThrottle {
	return newReportThrottleWithClock(func() time.Duration { return time.Since(throttleEpoch) })
}

// newReportThrottleWithClock takes a monotonic clock (time elapsed since an
// arbitrary start), so tests can drive it.
func newReportThrottleWithClock(now func() time.Duration) *reportThrottle {
	return &reportThrottle{now: now}
}

// record counts one occurrence and returns the count to report, or 0 when
// the occurrence is suppressed (folded into the next report).
func (t *reportThrottle) record() uint64 {
	t.mu.Lock()
	defer t.mu.Unlock()
	now := t.now()
	t.pending++
	if t.hasReport && now-t.lastReport < reportInterval {
		return 0
	}
	t.hasReport = true
	t.lastReport = now
	count := t.pending
	t.pending = 0
	return count
}

type guardedListener struct {
	l WebSocketListener
	// throttle may be set by tests with an injected clock; otherwise it is
	// created on first use, so a plain &guardedListener{l: l} works.
	throttle     *reportThrottle
	throttleOnce sync.Once
}

var _ WebSocketListener = (*guardedListener)(nil)

func (g *guardedListener) throttleOrInit() *reportThrottle {
	g.throttleOnce.Do(func() {
		if g.throttle == nil {
			g.throttle = newReportThrottle()
		}
	})
	return g.throttle
}

// recoverPanic must be deferred directly by the guarded method.
func (g *guardedListener) recoverPanic(name string) {
	r := recover()
	if r == nil {
		return
	}
	count := g.throttleOrInit().record()
	if count == 0 {
		return
	}
	g.report(ErrorInfo{
		Code:       errCodeCallbackFailed,
		SourceKind: ErrorSourceKindClient,
		Message:    fmt.Sprintf("Listener %s panicked: %v (%d in the last 1s)", name, r, count),
		Headers:    map[string]string{},
	})
}

// report hands info to the listener's OnError; a panic there is logged only.
func (g *guardedListener) report(info ErrorInfo) {
	defer func() {
		if r := recover(); r != nil {
			log.Printf("marketdata: listener OnError panicked: %v", r)
		}
	}()
	g.l.OnError(info)
}

func (g *guardedListener) OnConnected() {
	defer g.recoverPanic("OnConnected")
	g.l.OnConnected()
}

func (g *guardedListener) OnAuthenticated(dataJson *string) {
	defer g.recoverPanic("OnAuthenticated")
	g.l.OnAuthenticated(dataJson)
}

func (g *guardedListener) OnUnauthenticated(dataJson *string) {
	defer g.recoverPanic("OnUnauthenticated")
	g.l.OnUnauthenticated(dataJson)
}

func (g *guardedListener) OnDisconnected(willReconnect bool) {
	defer g.recoverPanic("OnDisconnected")
	g.l.OnDisconnected(willReconnect)
}

func (g *guardedListener) OnMessage(message StreamMessage) {
	defer g.recoverPanic("OnMessage")
	g.l.OnMessage(message)
}

// OnError: a panic here is only logged. Reporting it back to OnError would
// recurse.
func (g *guardedListener) OnError(info ErrorInfo) {
	defer func() {
		if r := recover(); r != nil {
			log.Printf("marketdata: listener OnError panicked: %v", r)
		}
	}()
	g.l.OnError(info)
}

func (g *guardedListener) OnReconnecting(attempt uint32) {
	defer g.recoverPanic("OnReconnecting")
	g.l.OnReconnecting(attempt)
}

func (g *guardedListener) OnReconnectFailed(attempts uint32) {
	defer g.recoverPanic("OnReconnectFailed")
	g.l.OnReconnectFailed(attempts)
}

func (g *guardedListener) OnMessagesDropped(count uint64) {
	defer g.recoverPanic("OnMessagesDropped")
	g.l.OnMessagesDropped(count)
}
