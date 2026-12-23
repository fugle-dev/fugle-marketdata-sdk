/**
 * Performance Benchmark Tests for Node.js Binding
 *
 * No network: requests go to a loopback server. The benchmarks against the live
 * API are in performance-integration.test.js.
 *
 * Run: npm test -- --testPathPattern=performance.test
 */

const http = require('http');
const { RestClient } = require('../');

describe('Performance Benchmarks', () => {
  describe('Client Creation', () => {
    test('client creation latency', () => {
      const iterations = 100;
      const start = performance.now();

      for (let i = 0; i < iterations; i++) {
        const client = new RestClient({ apiKey: 'test-key' });
      }

      const elapsed = performance.now() - start;
      const avgMs = elapsed / iterations;

      console.log(`Client creation: ${avgMs.toFixed(2)}ms avg (${iterations} iterations)`);
      expect(avgMs).toBeLessThan(10); // Should be < 10ms per client
    });
  });

  describe('FFI Overhead', () => {
    let server;
    let requestCount = 0;

    beforeAll(async () => {
      server = http.createServer((req, res) => {
        requestCount += 1;
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end('{"symbol":"2330"}');
      });
      await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    });

    afterAll(async () => {
      // The Rust client pools keep-alive connections; close them or jest hangs.
      server.closeAllConnections();
      await new Promise((resolve) => server.close(resolve));
    });

    test('quote method call overhead (no network)', async () => {
      const client = new RestClient({ apiKey: 'test-key', baseUrl: `http://127.0.0.1:${server.address().port}` });
      const iterations = 10;
      const latencies = [];

      for (let i = 0; i < iterations; i++) {
        const start = performance.now();
        const quote = await client.stock.intraday.quote('2330');
        latencies.push(performance.now() - start);
        expect(quote.symbol).toBe('2330');
      }
      expect(requestCount).toBe(iterations);

      // Remove outliers and calculate median
      latencies.sort((a, b) => a - b);
      const median = latencies[Math.floor(latencies.length / 2)];

      console.log(`FFI overhead: ${median.toFixed(2)}ms median`);
      // FFI overhead should be reasonable
      expect(median).toBeLessThan(100);
    });
  });
});
