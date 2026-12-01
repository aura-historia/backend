// A small Loops API client. It paces requests under the Content API limit (60 per rolling minute
// per team), retries 429 responses, and retries reads after network or server errors. Writes are
// not retried after an ambiguous failure: a write that may have been applied is reported instead.

const DEFAULT_BASE_URL = 'https://app.loops.so/api';
const DEFAULT_MIN_INTERVAL_MS = 1100;
const MAX_ATTEMPTS = 5;
// A long Retry-After, such as a daily preview limit, fails the run instead of stalling the job.
const MAX_RETRY_AFTER_MS = 60_000;

export class LoopsApiError extends Error {
  constructor(method, path, status, message) {
    super(`Loops ${method} ${path} failed with ${status}: ${message}`);
    this.method = method;
    this.path = path;
    this.status = status;
  }
}

export class LoopsClient {
  constructor({ apiKey, baseUrl = DEFAULT_BASE_URL, minIntervalMs = DEFAULT_MIN_INTERVAL_MS, fetchImpl = fetch, sleep }) {
    if (!apiKey) throw new Error('LOOPS_API_KEY is not set');
    this.apiKey = apiKey;
    this.baseUrl = baseUrl.replace(/\/$/, '');
    this.minIntervalMs = minIntervalMs;
    this.fetch = fetchImpl;
    this.sleep = sleep ?? ((ms) => new Promise((resolve) => setTimeout(resolve, ms)));
    this.nextRequestAt = 0;
  }

  get(path, query) {
    return this.request('GET', path, { query });
  }

  post(path, body) {
    return this.request('POST', path, { body });
  }

  delete(path, body) {
    return this.request('DELETE', path, { body });
  }

  async request(method, path, { query, body } = {}) {
    const url = new URL(`${this.baseUrl}${path}`);
    for (const [key, value] of Object.entries(query ?? {})) url.searchParams.set(key, value);
    for (let attempt = 1; ; attempt += 1) {
      await this.pace();
      let response;
      try {
        response = await this.fetch(url, {
          method,
          headers: {
            authorization: `Bearer ${this.apiKey}`,
            ...(body === undefined ? {} : { 'content-type': 'application/json' }),
          },
          body: body === undefined ? undefined : JSON.stringify(body),
        });
      } catch (error) {
        if (method === 'GET' && attempt < MAX_ATTEMPTS) {
          await this.sleep(2 ** attempt * 1000);
          continue;
        }
        throw new LoopsApiError(method, path, 'network error', error.message);
      }
      const retryAfterMs = Number(response.headers.get('retry-after')) * 1000;
      if (response.status === 429 && attempt < MAX_ATTEMPTS && !(retryAfterMs > MAX_RETRY_AFTER_MS)) {
        await this.sleep(retryAfterMs > 0 ? retryAfterMs : 2 ** attempt * 1000);
        continue;
      }
      if (response.status >= 500 && method === 'GET' && attempt < MAX_ATTEMPTS) {
        await this.sleep(2 ** attempt * 1000);
        continue;
      }
      return this.parse(method, path, response);
    }
  }

  async parse(method, path, response) {
    const text = await response.text();
    let payload = null;
    if (text !== '') {
      try {
        payload = JSON.parse(text);
      } catch {
        payload = null;
      }
    }
    if (!response.ok) {
      const message = typeof payload?.message === 'string' ? payload.message : response.statusText || 'no message';
      throw new LoopsApiError(method, path, response.status, message);
    }
    return payload;
  }

  async pace() {
    const wait = this.nextRequestAt - Date.now();
    if (wait > 0) await this.sleep(wait);
    this.nextRequestAt = Date.now() + this.minIntervalMs;
  }
}

/** Reads every page of a cursor-paginated list endpoint. */
export async function listAll(loops, path, query = {}) {
  const items = [];
  let cursor;
  do {
    const page = await loops.get(path, { perPage: '50', ...query, ...(cursor ? { cursor } : {}) });
    items.push(...page.data);
    cursor = page.pagination?.nextCursor;
  } while (cursor);
  return items;
}
