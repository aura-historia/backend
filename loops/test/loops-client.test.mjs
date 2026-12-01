import assert from 'node:assert/strict';
import { describe, test } from 'node:test';

import { LoopsApiError, LoopsClient, listAll } from '../src/loops-client.mjs';

function scripted(responses) {
  const calls = [];
  const fetchImpl = async (url, init) => {
    calls.push({ url: String(url), ...init });
    const next = responses.shift();
    if (next instanceof Error) throw next;
    return new Response(next.body === undefined ? '' : JSON.stringify(next.body), {
      status: next.status ?? 200,
      headers: next.headers ?? {},
    });
  };
  const client = new LoopsClient({ apiKey: 'secret-key', minIntervalMs: 0, fetchImpl, sleep: async () => {} });
  return { client, calls };
}

describe('the Loops client', () => {
  test('should send the key as a bearer token and JSON bodies', async () => {
    const { client, calls } = scripted([{ body: { ok: true } }]);
    assert.deepEqual(await client.post('/v1/footers', { name: 'x' }), { ok: true });
    assert.equal(calls[0].url, 'https://app.loops.so/api/v1/footers');
    assert.equal(calls[0].headers.authorization, 'Bearer secret-key');
    assert.equal(calls[0].body, '{"name":"x"}');
  });

  test('should retry a write that was rate limited', async () => {
    const { client, calls } = scripted([{ status: 429, headers: { 'retry-after': '1' } }, { body: { ok: true } }]);
    assert.deepEqual(await client.post('/v1/footers', {}), { ok: true });
    assert.equal(calls.length, 2);
  });

  test('should fail instead of waiting out a long Retry-After', async () => {
    const { client, calls } = scripted([{ status: 429, headers: { 'retry-after': '3600' }, body: { message: 'daily preview limit' } }]);
    await assert.rejects(client.post('/v1/email-messages/m1/preview', {}), (error) => error.status === 429);
    assert.equal(calls.length, 1);
  });

  test('should retry a read after a server error but not a write', async () => {
    const read = scripted([{ status: 502 }, { body: [] }]);
    assert.deepEqual(await read.client.get('/v1/lists'), []);
    const write = scripted([{ status: 502, body: { message: 'bad gateway' } }]);
    await assert.rejects(write.client.post('/v1/footers', {}), (error) => error instanceof LoopsApiError && error.status === 502);
    assert.equal(write.calls.length, 1);
  });

  test('should report the Loops message without the API key', async () => {
    const { client } = scripted([{ status: 409, body: { message: 'stale expectedRevisionId' } }]);
    await assert.rejects(client.post('/v1/email-messages/m1', {}), (error) => {
      assert.equal(error.message, 'Loops POST /v1/email-messages/m1 failed with 409: stale expectedRevisionId');
      assert.ok(!error.message.includes('secret-key'));
      return true;
    });
  });

  test('should read every page of a list', async () => {
    const { client, calls } = scripted([
      { body: { pagination: { nextCursor: 'c2' }, data: [1, 2] } },
      { body: { pagination: { nextCursor: null }, data: [3] } },
    ]);
    assert.deepEqual(await listAll(client, '/v1/footers'), [1, 2, 3]);
    assert.match(calls[1].url, /cursor=c2/);
  });
});
