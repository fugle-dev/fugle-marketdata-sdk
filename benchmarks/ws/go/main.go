// WebSocket benchmark client -- new Rust-core SDK (Go / UniFFI binding)
//
// Connects to the mock server, subscribes, receives data messages, and
// reports throughput / latency / memory metrics as a single JSON line on stdout.
//
// Build and run (run.sh rebuilds when sources change):
//   ./run.sh --url ws://localhost:8765 --timeout 60000

package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"math"
	"os"
	"runtime"
	"sort"
	"syscall"
	"time"

	marketdata "github.com/fugle-dev/fugle-marketdata-go/v3"
)

func main() {
	url := flag.String("url", "ws://localhost:8765", "WebSocket server URL")
	timeout := flag.Int("timeout", 60000, "Timeout in milliseconds")
	flag.Parse()

	// Metrics state
	var received int
	var t0 int64
	t0Set := false
	latencies := make([]float64, 0, 500000)
	maxSerial := -1
	var serverStats map[string]interface{}
	done := make(chan struct{})

	// Force GC before benchmark
	runtime.GC()

	var startMem runtime.MemStats
	runtime.ReadMemStats(&startMem)
	// Process-wide CPU (all threads, including the Rust runtime's), so the
	// column is comparable with the other clients (#215).
	var startRu syscall.Rusage
	syscall.Getrusage(syscall.RUSAGE_SELF, &startRu)

	// Create raw WebSocket client (bypass channel wrapper for max perf)
	listener := &benchListener{
		onMsg: func(msg marketdata.StreamMessage) {
			ev := msg.Event

			if ev == "warmup" {
				return
			}

			if ev == "bench_done" {
				if msg.DataJson != nil {
					var data map[string]interface{}
					if json.Unmarshal([]byte(*msg.DataJson), &data) == nil {
						serverStats = data
					}
				}
				close(done)
				return
			}

			if ev == "data" {
				if !t0Set {
					t0 = time.Now().UnixMilli()
					t0Set = true
				}
				received++

				if msg.DataJson != nil {
					var data map[string]interface{}
					if json.Unmarshal([]byte(*msg.DataJson), &data) == nil {
						if ts, ok := data["server_ts"].(float64); ok {
							now := time.Now().UnixMilli()
							latencies = append(latencies, float64(now)-ts)
						}
						if s, ok := data["serial"].(float64); ok {
							if int(s) > maxSerial {
								maxSerial = int(s)
							}
						}
					}
				}
			}
		},
		onErr: func(err marketdata.ErrorInfo) {
			fmt.Fprintf(os.Stderr, "error: %s\n", err.Message)
		},
	}

	// Unbounded queue: the default drops messages (and possibly bench_done)
	// while OnMessage lags a burst, and the benchmark measures full delivery.
	apiKey := "bench-key"
	client, err := marketdata.WebSocketClientNewWithCredentials(
		marketdata.CredentialsRecord{ApiKey: &apiKey}, listener, marketdata.WebSocketEndpointStock,
		url, nil, nil, nil, nil,
		&marketdata.MessageQueueConfigRecord{Overflow: marketdata.MessageOverflowRecordUnbounded},
		nil,
	)
	if err != nil {
		fmt.Fprintf(os.Stderr, "create client failed: %v\n", err)
		os.Exit(1)
	}

	if err := client.Connect(); err != nil {
		fmt.Fprintf(os.Stderr, "connect failed: %v\n", err)
		os.Exit(1)
	}

	if err := client.Subscribe("trades", []string{"2330"}, nil); err != nil {
		fmt.Fprintf(os.Stderr, "subscribe failed: %v\n", err)
		os.Exit(1)
	}

	// Wait for bench_done or timeout
	select {
	case <-done:
	case <-time.After(time.Duration(*timeout) * time.Millisecond):
		fmt.Fprintf(os.Stderr, "TIMEOUT: did not receive bench_done within %d ms\n", *timeout)
	}

	// Report. Nothing should be dropped with an unbounded queue; the drop
	// callback batches its counts until OnDisconnected, so read the total.
	dropped := client.MessagesDroppedTotal()
	var elapsed int64
	if t0Set {
		elapsed = time.Now().UnixMilli() - t0
	}
	var endRu syscall.Rusage
	syscall.Getrusage(syscall.RUSAGE_SELF, &endRu)
	cpuUser := timevalMs(endRu.Utime) - timevalMs(startRu.Utime)
	cpuSystem := timevalMs(endRu.Stime) - timevalMs(startRu.Stime)

	var endMem runtime.MemStats
	runtime.ReadMemStats(&endMem)
	memDelta := float64(endMem.Sys-startMem.Sys) / 1e6

	// Sort latencies
	sort.Float64s(latencies)

	percentile := func(sorted []float64, p int) interface{} {
		if len(sorted) == 0 {
			return nil
		}
		idx := int(math.Ceil(float64(p)/100.0*float64(len(sorted)))) - 1
		if idx < 0 {
			idx = 0
		}
		if idx >= len(sorted) {
			idx = len(sorted) - 1
		}
		return math.Round(sorted[idx]*100) / 100
	}

	var ssCount interface{}
	var ssMps interface{}
	if serverStats != nil {
		ssCount = serverStats["count"]
		ssMps = serverStats["server_msgs_per_sec"]
	}

	var lost interface{}
	if ssCount != nil {
		if c, ok := ssCount.(float64); ok {
			lost = int(c) - received
		}
	}

	var msgsPerSec int
	if elapsed > 0 {
		msgsPerSec = int(float64(received) / float64(elapsed) * 1000)
	}

	result := map[string]interface{}{
		"sdk":                 "rust-core-go",
		"count":               received,
		"expected":            ssCount,
		"lost":                lost,
		"dropped":             dropped,
		"elapsed_ms":          elapsed,
		"msgs_per_sec":        msgsPerSec,
		"latency_p50_ms":      percentile(latencies, 50),
		"latency_p99_ms":      percentile(latencies, 99),
		"latency_min_ms":      nil,
		"latency_max_ms":      nil,
		"mem_rss_delta_mb":    math.Round(memDelta*10) / 10,
		"cpu_user_ms":         math.Round(cpuUser*10) / 10,
		"cpu_system_ms":       math.Round(cpuSystem*10) / 10,
		"server_msgs_per_sec": ssMps,
	}

	if len(latencies) > 0 {
		result["latency_min_ms"] = latencies[0]
		result["latency_max_ms"] = latencies[len(latencies)-1]
	}

	out, _ := json.Marshal(result)
	fmt.Println(string(out))

	client.Disconnect()
	client.Destroy()
	time.Sleep(200 * time.Millisecond)
	os.Exit(0)
}

// benchListener implements WebSocketListener directly (not channel-based)
// for maximum performance in benchmarking
type benchListener struct {
	onMsg func(marketdata.StreamMessage)
	onErr func(marketdata.ErrorInfo)
}

func (l *benchListener) OnConnected()                               {}
func (l *benchListener) OnAuthenticated(dataJson *string)           {}
func (l *benchListener) OnUnauthenticated(dataJson *string)         {}
func (l *benchListener) OnDisconnected(willReconnect bool)          {}
func (l *benchListener) OnMessage(message marketdata.StreamMessage) { l.onMsg(message) }
func (l *benchListener) OnError(err marketdata.ErrorInfo)           { l.onErr(err) }
func (l *benchListener) OnReconnecting(attempt uint32)              {}
func (l *benchListener) OnReconnectFailed(attempts uint32)          {}
func (l *benchListener) OnMessagesDropped(count uint64)             {} // reported from MessagesDroppedTotal

// timevalMs converts a getrusage Timeval to milliseconds.
func timevalMs(tv syscall.Timeval) float64 {
	return float64(tv.Sec)*1000 + float64(tv.Usec)/1000
}
