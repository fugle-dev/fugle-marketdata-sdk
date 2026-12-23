/**
 * Configuration tests for v0.3.0 options-based constructors
 *
 * Tests validate:
 * 1. Options object constructor works
 * 2. Exactly-one-auth validation
 * 3. Config validation for reconnect/healthCheck
 * 4. TypeScript type inference
 */

// Note: These tests require the built native module
// Run: npm run build && npm test

import { RestClient, WebSocketClient } from '../index';
import type {
  MarketDataError,
  RestClientOptions,
  StockWebSocketClient,
  WebSocketAuthData,
  WebSocketClientOptions,
  WebSocketDisconnectEvent,
  WebSocketDisconnectIntent,
} from '../index';

// Errors come from the native module's realm, so `instanceof Error` is false
// under jest; check the brand instead (same as errors.test.js).
const isError = (value: unknown): boolean => Object.prototype.toString.call(value) === '[object Error]';

describe('RestClient constructor', () => {
  describe('authentication', () => {
    it('accepts apiKey auth', () => {
      const client = new RestClient({ apiKey: 'test-key' });
      expect(client).toBeDefined();
      expect(client.stock).toBeDefined();
    });

    it('accepts bearerToken auth', () => {
      const client = new RestClient({ bearerToken: 'test-token' });
      expect(client).toBeDefined();
    });

    it('accepts sdkToken auth', () => {
      const client = new RestClient({ sdkToken: 'test-sdk-token' });
      expect(client).toBeDefined();
    });

    it('accepts baseUrl option', () => {
      const client = new RestClient({
        apiKey: 'test-key',
        baseUrl: 'https://custom.api'
      });
      expect(client).toBeDefined();
    });

    it('throws error when no auth provided', () => {
      // Every credential field is optional in RestClientOptions, so this
      // compiles; the exactly-one rule is enforced at runtime by core.
      expect(() => {
        new RestClient({});
      }).toThrow('exactly one non-empty credential');
    });

    it('throws error when multiple auth provided', () => {
      expect(() => {
        new RestClient({ apiKey: 'key', bearerToken: 'token' });
      }).toThrow('exactly one non-empty credential');
    });

    it.each([{ apiKey: '' }, { bearerToken: '   ' }, { sdkToken: '\t' }])(
      'rejects blank credential %p with code 1004',
      (options) => {
        let caught: any;
        try {
          new RestClient(options);
        } catch (err) {
          caught = err;
        }
        expect(isError(caught)).toBe(true);
        expect(caught.code).toBe(1004);
        expect(caught.sourceKind).toBe('client');
      },
    );

    it('ignores a blank credential next to a real one', () => {
      expect(new RestClient({ apiKey: '', sdkToken: 'token' })).toBeDefined();
    });
  });
});

describe('WebSocketClient constructor', () => {
  describe('authentication', () => {
    it('accepts apiKey auth', () => {
      const ws = new WebSocketClient({ apiKey: 'test-key' });
      expect(ws).toBeDefined();
      expect(ws.stock).toBeDefined();
      expect(ws.futopt).toBeDefined();
    });

    it('accepts bearerToken auth', () => {
      const ws = new WebSocketClient({ bearerToken: 'test-token' });
      expect(ws).toBeDefined();
    });

    it('throws error when no auth provided', () => {
      // See the RestClient case: optional fields, runtime enforcement.
      expect(() => {
        new WebSocketClient({});
      }).toThrow('exactly one non-empty credential');
    });

    it('rejects a blank credential with code 1004', () => {
      let caught: any;
      try {
        new WebSocketClient({ apiKey: '  ' });
      } catch (err) {
        caught = err;
      }
      expect(isError(caught)).toBe(true);
      expect(caught.code).toBe(1004);
    });
  });

  describe('reconnect config', () => {
    it('accepts reconnect options', () => {
      const ws = new WebSocketClient({
        apiKey: 'test-key',
        reconnect: {
          maxAttempts: 10,
          initialDelayMs: 2000,
          maxDelayMs: 120000
        }
      });
      expect(ws).toBeDefined();
    });

    it('accepts partial reconnect options', () => {
      const ws = new WebSocketClient({
        apiKey: 'test-key',
        reconnect: { maxAttempts: 3 }
      });
      expect(ws).toBeDefined();
    });

    it('accepts maxAttempts 0 as unlimited', () => {
      const ws = new WebSocketClient({
        apiKey: 'test-key',
        reconnect: { maxAttempts: 0 }
      });
      expect(ws).toBeDefined();
    });

    it('accepts reconnect disabled', () => {
      const ws = new WebSocketClient({
        apiKey: 'test-key',
        reconnect: { enabled: false }
      });
      expect(ws).toBeDefined();
    });

    it('throws error for invalid initialDelayMs', () => {
      expect(() => {
        new WebSocketClient({
          apiKey: 'test-key',
          reconnect: { initialDelayMs: 50 } // Below 100ms minimum
        });
      }).toThrow();
    });
  });

  describe('healthCheck config', () => {
    it('accepts healthCheck options', () => {
      const ws = new WebSocketClient({
        apiKey: 'test-key',
        healthCheck: {
          enabled: true,
          probeEnabled: true,
          idleProbeAfterMs: 20000,
          probeTimeoutMs: 5000
        }
      });
      expect(ws).toBeDefined();
    });

    it('accepts partial healthCheck options', () => {
      const ws = new WebSocketClient({
        apiKey: 'test-key',
        healthCheck: { enabled: true }
      });
      expect(ws).toBeDefined();
    });

    it('throws error for invalid idleProbeAfterMs', () => {
      expect(() => {
        new WebSocketClient({
          apiKey: 'test-key',
          healthCheck: { probeEnabled: true, idleProbeAfterMs: 1000 } // Below 5000ms minimum
        });
      }).toThrow();
    });
  });

  describe('authTimeoutMs (#199)', () => {
    it('accepts authTimeoutMs', () => {
      const ws = new WebSocketClient({ apiKey: 'test-key', authTimeoutMs: 15000 });
      expect(ws).toBeDefined();
    });

    it('rejects authTimeoutMs of 0 or below with code 1004', () => {
      for (const authTimeoutMs of [0, -1]) {
        let thrown: unknown;
        try {
          new WebSocketClient({ apiKey: 'test-key', authTimeoutMs });
        } catch (e) {
          thrown = e;
        }
        expect(isError(thrown)).toBe(true);
        expect((thrown as { code?: number }).code).toBe(1004);
        expect((thrown as Error).message).toContain('auth_timeout_ms must be greater than 0');
      }
    });
  });

  describe('combined config', () => {
    it('accepts both reconnect and healthCheck', () => {
      const ws = new WebSocketClient({
        apiKey: 'test-key',
        reconnect: { maxAttempts: 10 },
        healthCheck: { probeEnabled: true, idleProbeAfterMs: 15000 }
      });
      expect(ws).toBeDefined();
    });
  });
});

describe('TypeScript type inference', () => {
  it('RestClientOptions type works correctly', () => {
    // These should compile without errors
    const opts1: RestClientOptions = { apiKey: 'key' };
    const opts2: RestClientOptions = { bearerToken: 'token' };
    const opts3: RestClientOptions = { sdkToken: 'sdk', baseUrl: 'url' };

    expect(opts1.apiKey).toBe('key');
    expect(opts2.bearerToken).toBe('token');
    expect(opts3.sdkToken).toBe('sdk');
  });

  it('WebSocketClientOptions type works correctly', () => {
    const opts: WebSocketClientOptions = {
      apiKey: 'key',
      reconnect: { maxAttempts: 5 },
      healthCheck: { enabled: false }
    };

    expect(opts.apiKey).toBe('key');
    expect(opts.reconnect?.maxAttempts).toBe(5);
    expect(opts.healthCheck?.enabled).toBe(false);
  });

  it('disconnect handlers see intent and willReconnect (#293)', () => {
    const ws = new WebSocketClient({ apiKey: 'key' });
    const seen: WebSocketDisconnectIntent[] = [];
    // The handler's parameter is inferred from the event name.
    ws.stock.on('disconnect', ({ code, reason, intent, willReconnect }) => {
      const c: number | null = code;
      const r: string = reason;
      const w: boolean = willReconnect;
      seen.push(intent);
      void [c, r, w];
    });
    const event: WebSocketDisconnectEvent = { code: null, reason: '', intent: 'network', willReconnect: true };
    // @ts-expect-error not one of 'client' | 'server' | 'network'
    const bad: WebSocketDisconnectIntent = 'peer';

    expect(event.intent).toBe('network');
    expect(seen).toEqual([]);
    void bad;
  });

  it('MarketDataError has the server data of rejected credentials (#445)', () => {
    const read = (err: MarketDataError): string | undefined => {
      const data: WebSocketAuthData | undefined = err.data;
      return data?.message;
    };
    const err: MarketDataError = Object.assign(new Error('no'), {
      code: 2002, sourceKind: 'auth' as const, status: null, body: null, requestId: null, headers: {},
    });
    expect(read(err)).toBeUndefined();
    expect(read({ ...err, name: 'Error', message: 'no', data: { message: 'no' } })).toBe('no');
  });

  it('the EventEmitter methods are typed like on() (#307)', () => {
    const ws = new WebSocketClient({ apiKey: 'key' });
    const onMessage = (data: string) => void data;
    // Each returns the client, so calls chain.
    const chained: StockWebSocketClient = ws.stock
      .addListener('message', onMessage)
      .once('authenticated', (data) => void data)
      .off('message', onMessage)
      .removeListener('message', onMessage)
      .removeAllListeners('message')
      .removeAllListeners();
    const count: number = ws.futopt.listenerCount('error');
    expect(chained.listenerCount('message')).toBe(0);
    expect(count).toBe(0);

    // @ts-expect-error a message listener takes the frame as a string
    ws.stock.once('message', (data: number) => void data);
    // @ts-expect-error not an event
    ws.stock.listenerCount('nonexistent');
  });
});
