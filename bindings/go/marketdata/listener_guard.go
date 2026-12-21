// listener_guard.go - keeps a panic in a caller's listener from ending the process.
//
// Core calls the listener from its own threads through cgo. A panic that
// unwinds through a cgo callback cannot be recovered by anyone further up and
// ends the whole process. guardedListener recovers it at the boundary and
// logs it, the same way net/http treats a panicking handler: the event that
// panicked is lost, later events are delivered as usual.
package marketdata_uniffi

import (
	"log"
	"runtime/debug"
)

type guardedListener struct {
	l WebSocketListener
}

var _ WebSocketListener = (*guardedListener)(nil)

func (g *guardedListener) recoverPanic(name string) {
	if r := recover(); r != nil {
		log.Printf("marketdata: listener %s panicked: %v\n%s", name, r, debug.Stack())
	}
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

func (g *guardedListener) OnError(info ErrorInfo) {
	defer g.recoverPanic("OnError")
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
