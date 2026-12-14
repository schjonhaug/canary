/**
 * @jest-environment node
 */
import { NextRequest } from 'next/server';
import { GET, POST, PUT, DELETE } from './route';

// Store original fetch so we can restore it
const originalFetch = global.fetch;

beforeEach(() => {
  jest.spyOn(console, 'error').mockImplementation(() => {});
});

afterEach(() => {
  global.fetch = originalFetch;
  jest.restoreAllMocks();
});

function makeRequest(
  method: string,
  path: string,
  options?: { headers?: Record<string, string>; body?: BodyInit }
) {
  const url = `http://localhost:3001/api/${path}`;
  const init: RequestInit & { duplex?: 'half' } = { method };
  if (options?.headers) init.headers = options.headers;
  if (options?.body) {
    init.body = options.body;
    if (options.body instanceof ReadableStream) init.duplex = 'half';
  }
  return new NextRequest(url, init);
}

function callHandler(method: string, request: NextRequest, slug: string[]) {
  const params = Promise.resolve({ slug });
  switch (method) {
    case 'GET': return GET(request, { params });
    case 'POST': return POST(request, { params });
    case 'PUT': return PUT(request, { params });
    case 'DELETE': return DELETE(request, { params });
    default: throw new Error(`Unknown method: ${method}`);
  }
}

function mockFetch(response: Partial<Response>) {
  const headers = new Headers(response.headers);
  global.fetch = jest.fn().mockResolvedValue({
    status: response.status ?? 200,
    statusText: response.statusText ?? 'OK',
    body: response.body ?? null,
    headers,
  });
  return global.fetch as jest.Mock;
}

describe('API Proxy Route', () => {
  describe('successful proxying', () => {
    it('forwards GET requests to the backend', async () => {
      const mock = mockFetch({ status: 200, headers: { 'content-type': 'application/json' } });

      const request = makeRequest('GET', 'wallets');
      const response = await callHandler('GET', request, ['wallets']);

      expect(response.status).toBe(200);
      expect(mock).toHaveBeenCalledWith(
        expect.stringContaining('/api/wallets'),
        expect.objectContaining({ method: 'GET', signal: expect.any(AbortSignal) })
      );
    });

    it('forwards bounded POST bodies to the backend', async () => {
      const mock = mockFetch({ status: 201 });
      const body = JSON.stringify({ name: 'My Wallet' });

      const request = makeRequest('POST', 'wallets', {
        headers: { 'content-type': 'application/json' },
        body,
      });
      const response = await callHandler('POST', request, ['wallets']);

      expect(response.status).toBe(201);
      expect(mock).toHaveBeenCalledWith(
        expect.stringContaining('/api/wallets'),
        expect.objectContaining({ method: 'POST', body: expect.any(Uint8Array) })
      );
    });

    it('forwards DELETE requests to the backend', async () => {
      const mock = mockFetch({ status: 200 });

      const request = makeRequest('DELETE', 'wallets/abc123/balance-alerts/1');
      const response = await callHandler('DELETE', request, ['wallets', 'abc123', 'balance-alerts', '1']);

      expect(response.status).toBe(200);
      expect(mock).toHaveBeenCalledWith(
        expect.stringContaining('/api/wallets/abc123/balance-alerts/1'),
        expect.objectContaining({ method: 'DELETE' })
      );
    });

    it('forwards browser trust and authentication headers', async () => {
      const mock = mockFetch({ status: 200 });

      const request = makeRequest('GET', 'wallets', {
        headers: {
          authorization: 'Bearer token123',
          cookie: 'auth_token=abc',
          origin: 'http://localhost:3001',
          referer: 'http://localhost:3001/wallets',
          'sec-fetch-site': 'same-origin',
          host: '192.168.1.50:3005',
        },
      });
      await callHandler('GET', request, ['wallets']);

      expect(mock).toHaveBeenCalledWith(
        expect.any(String),
        expect.objectContaining({
          headers: expect.objectContaining({
            authorization: 'Bearer token123',
            cookie: 'auth_token=abc',
            origin: 'http://localhost:3001',
            referer: 'http://localhost:3001/wallets',
            'sec-fetch-site': 'same-origin',
            'x-canary-public-origin': 'http://192.168.1.50:3005',
          }),
        })
      );
    });

    describe('client address forwarding', () => {
      const originalSetting = process.env.CANARY_FORWARD_CLIENT_IP;

      afterEach(() => {
        if (originalSetting === undefined) {
          delete process.env.CANARY_FORWARD_CLIENT_IP;
        } else {
          process.env.CANARY_FORWARD_CLIENT_IP = originalSetting;
        }
      });

      async function forwardedHeaders() {
        const mock = mockFetch({ status: 200 });
        const request = makeRequest('POST', 'auth/login', {
          headers: { 'x-forwarded-for': '203.0.113.10' },
        });
        await callHandler('POST', request, ['auth', 'login']);
        return mock.mock.calls[0][1].headers as Record<string, string>;
      }

      it('drops a client-supplied X-Forwarded-For by default', async () => {
        delete process.env.CANARY_FORWARD_CLIENT_IP;
        expect(await forwardedHeaders()).not.toHaveProperty('x-forwarded-for');
      });

      it('forwards X-Forwarded-For when the deployment opts in', async () => {
        process.env.CANARY_FORWARD_CLIENT_IP = 'true';
        expect(await forwardedHeaders()).toHaveProperty(
          'x-forwarded-for',
          '203.0.113.10'
        );
      });
    });

    it('derives the public origin from one forwarded proto and host pair', async () => {
      const mock = mockFetch({ status: 200 });
      const request = makeRequest('POST', 'auth/login', {
        headers: {
          host: 'canary:3001',
          'x-forwarded-proto': 'https',
          'x-forwarded-host': 'Canary.Node.Local:443',
        },
        body: '{}',
      });

      await callHandler('POST', request, ['auth', 'login']);

      expect(mock.mock.calls[0][1].headers).toEqual(
        expect.objectContaining({ 'x-canary-public-origin': 'https://canary.node.local' })
      );
    });

    it('overwrites a client-supplied public origin assertion', async () => {
      const mock = mockFetch({ status: 200 });
      const request = makeRequest('POST', 'auth/login', {
        headers: {
          host: '192.168.1.50:3005',
          'x-canary-public-origin': 'https://attacker.example',
        },
        body: '{}',
      });

      await callHandler('POST', request, ['auth', 'login']);

      expect(mock.mock.calls[0][1].headers['x-canary-public-origin']).toBe(
        'http://192.168.1.50:3005'
      );
    });

    it.each([
      [{ 'x-forwarded-proto': 'http' }],
      [{ 'x-forwarded-host': 'umbrel.local:3005' }],
      [{ 'x-forwarded-proto': 'http, https', 'x-forwarded-host': 'umbrel.local:3005' }],
      [{ 'x-forwarded-proto': 'http', 'x-forwarded-host': 'umbrel.local:3005, attacker.example' }],
      [{ 'x-forwarded-proto': 'ftp', 'x-forwarded-host': 'umbrel.local:3005' }],
      [{ 'x-forwarded-proto': 'http', 'x-forwarded-host': 'user@umbrel.local:3005' }],
    ])('does not assert a public origin for malformed forwarded headers', async (forwardedHeaders) => {
      const mock = mockFetch({ status: 200 });
      const request = makeRequest('POST', 'auth/login', {
        headers: {
          host: '192.168.1.50:3005',
          'x-canary-public-origin': 'https://attacker.example',
          ...forwardedHeaders,
        },
        body: '{}',
      });

      await callHandler('POST', request, ['auth', 'login']);

      expect(mock.mock.calls[0][1].headers['x-canary-public-origin']).toBeUndefined();
    });

    it('forwards query parameters', async () => {
      const mock = mockFetch({ status: 200 });

      const request = makeRequest('GET', 'wallets?page=2&limit=10');
      await callHandler('GET', request, ['wallets']);

      const calledUrl = (mock.mock.calls[0] as string[])[0];
      expect(calledUrl).toContain('page=2');
      expect(calledUrl).toContain('limit=10');
    });
  });

  describe('stream endpoint blocking', () => {
    it('returns 404 for stream endpoints', async () => {
      const request = makeRequest('GET', 'wallets/stream');
      const response = await callHandler('GET', request, ['wallets', 'stream']);

      expect(response.status).toBe(404);
      const text = await response.text();
      expect(text).toContain('Stream endpoints not supported');
    });
  });

  describe('timeout handling', () => {
    it('returns 504 when the backend times out', async () => {
      const timeoutError = new DOMException('The operation was aborted due to timeout', 'TimeoutError');
      global.fetch = jest.fn().mockRejectedValue(timeoutError);

      const request = makeRequest('DELETE', 'wallets/abc/balance-alerts/1');
      const response = await callHandler('DELETE', request, ['wallets', 'abc', 'balance-alerts', '1']);

      expect(response.status).toBe(504);
      const json = await response.json();
      expect(json.error).toBe('Backend request timed out');
    });

    it('passes an AbortSignal to fetch', async () => {
      const mock = mockFetch({ status: 200 });

      const request = makeRequest('GET', 'wallets');
      await callHandler('GET', request, ['wallets']);

      const fetchOptions = mock.mock.calls[0][1];
      expect(fetchOptions.signal).toBeInstanceOf(AbortSignal);
    });
  });

  describe('error handling', () => {
    it('returns 502 when the backend is unreachable', async () => {
      global.fetch = jest.fn().mockRejectedValue(new Error('fetch failed'));

      const request = makeRequest('GET', 'wallets');
      const response = await callHandler('GET', request, ['wallets']);

      expect(response.status).toBe(502);
      const json = await response.json();
      expect(json.error).toBe('Backend request failed');
      expect(json.details).toBeUndefined();
    });

    it('returns 502 with unknown error for non-Error throws', async () => {
      global.fetch = jest.fn().mockRejectedValue('something weird');

      const request = makeRequest('GET', 'wallets');
      const response = await callHandler('GET', request, ['wallets']);

      expect(response.status).toBe(502);
      const json = await response.json();
      expect(json.details).toBeUndefined();
    });
  });

  it('rejects requests with oversized declared bodies', async () => {
    const request = makeRequest('POST', 'wallets', {
      headers: { 'content-length': String(1024 * 1024 + 1) },
      body: '{}',
    });

    const response = await callHandler('POST', request, ['wallets']);

    expect(response.status).toBe(413);
    expect(global.fetch).toBe(originalFetch);
  });

  it('rejects oversized streamed bodies without content-length', async () => {
    const cancel = jest.fn();
    const request = makeRequest('POST', 'wallets', {
      body: new ReadableStream({
        start(controller) {
          controller.enqueue(new Uint8Array(1024 * 1024 + 1));
        },
        cancel,
      }),
    });
    expect(request.headers.get('content-length')).toBeNull();
    global.fetch = jest.fn();

    const response = await callHandler('POST', request, ['wallets']);

    expect(response.status).toBe(413);
    expect(global.fetch).not.toHaveBeenCalled();
    expect(cancel).toHaveBeenCalled();
  });

  it('times out stalled request bodies', async () => {
    jest.useFakeTimers();
    const cancel = jest.fn();
    const request = makeRequest('POST', 'wallets', {
      body: new ReadableStream({ cancel }),
    });

    try {
      const responsePromise = callHandler('POST', request, ['wallets']);
      await jest.advanceTimersByTimeAsync(30_000);
      const response = await responsePromise;

      expect(response.status).toBe(504);
      expect(global.fetch).toBe(originalFetch);
      expect(cancel).toHaveBeenCalled();
    } finally {
      jest.useRealTimers();
    }
  });

  describe('website mode', () => {
    const originalMode = process.env.NEXT_PUBLIC_CANARY_MODE;
    const originalApiUrl = process.env.API_URL;
    const originalPublicApiUrl = process.env.NEXT_PUBLIC_API_URL;

    beforeEach(() => {
      process.env.NEXT_PUBLIC_CANARY_MODE = 'website';
      delete process.env.API_URL;
      delete process.env.NEXT_PUBLIC_API_URL;
      global.fetch = jest.fn();
    });

    afterEach(() => {
      process.env.NEXT_PUBLIC_CANARY_MODE = originalMode;
      if (originalApiUrl === undefined) {
        delete process.env.API_URL;
      } else {
        process.env.API_URL = originalApiUrl;
      }
      if (originalPublicApiUrl === undefined) {
        delete process.env.NEXT_PUBLIC_API_URL;
      } else {
        process.env.NEXT_PUBLIC_API_URL = originalPublicApiUrl;
      }
    });

    it.each(['GET', 'POST', 'PUT', 'DELETE'])('returns 404 for %s requests without requiring API_URL', async (method) => {
      const request = makeRequest(method, 'wallets');
      const response = await callHandler(method, request, ['wallets']);

      expect(response.status).toBe(404);
      expect(global.fetch).not.toHaveBeenCalled();
    });
  });
});
