// released.go - what a method returns once its client is released (#440).
//
// uniffi-bindgen-go panics when a method is called on a destroyed object. A
// service shutting down can rarely guarantee that no goroutine is still
// calling the client, so scripts/patch-go-bindings.py makes every generated
// method ask tryIncrementPointer first and, once the object is released,
// return ClientClosed (code 2010) or, without an error result, a plain value.

package marketdata

import (
	"math"
	"unsafe"
)

// tryIncrementPointer is incrementPointer, except that it returns false once
// destroy has been called instead of panicking. When it returns true the
// caller must call decrementPointer; until then the object is not freed. Its
// other panics (the call counter overflowing, a failed clone) are kept.
func (ffiObject *FfiObject) tryIncrementPointer(debugName string) (unsafe.Pointer, bool) {
	// Take a reference first, so that a destroy from here on cannot free the
	// object before incrementPointer takes its own.
	for {
		counter := ffiObject.callCounter.Load()
		// destroyed without a negative counter: a call still running keeps
		// the object alive, but new calls are refused all the same.
		if counter <= -1 || ffiObject.destroyed.Load() {
			return nil, false
		}
		if counter == math.MaxInt64 {
			break // incrementPointer panics
		}
		if ffiObject.callCounter.CompareAndSwap(counter, counter+1) {
			defer ffiObject.decrementPointer()
			break
		}
	}
	return ffiObject.incrementPointer(debugName), true
}

// markReleased turns a zero FfiObject into one that is already destroyed:
// there is nothing to free, and destroy does nothing.
func (ffiObject *FfiObject) markReleased() {
	ffiObject.destroyed.Store(true)
	ffiObject.callCounter.Store(-1)
}

// clientClosedError is ClientClosed (code 2010) with message.
func clientClosedError(message string) error {
	return NewMarketDataErrorClientClosed(ErrorInfo{
		Code:       2010,
		SourceKind: ErrorSourceKindClient,
		Message:    message,
	})
}

// releasedError is what a generated method returns once its client has been
// destroyed.
func releasedError() error {
	return clientClosedError("Client closed: create a new client")
}
