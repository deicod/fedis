// M8-15. Run from the repository root with the pinned Mastodon checkout.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';

const payload = JSON.parse(readFileSync(new URL('./notification-mention.json', import.meta.url)));
assert.equal('access_token' in payload, false);

// Mastodon web v5.0.4. Only the fallback path runs, so the locale bundle,
// IntlMessageFormat and lodash imports aren't needed.
const source = readFileSync(
  '.reference/mastodon/app/javascript/mastodon/service_worker/web_push_notifications.js', 'utf8',
);
assert.equal(createHash('sha256').update(source).digest('hex'),
  'e7afa89b76dc3cc5fae38783eed27bb6c1d4e0698c44464118e7c099be364975');
let shown, opened, pending, requested;
const worker = runInNewContext(
  source.replace(/^import .*$/gm, '').replace(/^export /gm, '') +
    '\n({handlePush, handleNotificationClick})',
  {
    URL,
    self: {
      location: 'https://one.test/',
      registration: {
        getNotifications: async () => [],
        showNotification: async (title, options) => { shown = { ...options, title }; },
      },
      clients: {
        matchAll: async () => [],
        openWindow: async url => { opened = url; },
      },
    },
    fetch: async (url, options) => {
      requested = [url, options.method, options.headers.Authorization];
      return { ok: false, status: 401 };
    },
  },
);
const waitUntil = promise => { pending = promise; };
worker.handlePush({ data: { json: () => payload }, waitUntil });
await pending;
assert.deepEqual(requested, [
  'https://one.test/api/v1/notifications/1', 'get', 'Bearer undefined',
]);
for (const key of ['title', 'body', 'icon']) assert.equal(shown[key], payload[key]);
assert.equal(shown.actions, undefined);
worker.handleNotificationClick({ notification: { ...shown, close() {} }, waitUntil });
await pending;
assert.equal(opened, '/notifications');

// Mobile contract fixtures, not native runtimes. See the pinned model and
// receiver links in docs/notifications.md. Test one direct mention.
const iosRequired = {
  access_token: 'string', notification_id: 'number', notification_type: 'string',
  title: 'string', body: 'string',
};
const invalid = Object.keys(iosRequired).filter(k => typeof payload[k] !== iosRequired[k]);
assert.deepEqual(invalid, ['access_token']); // Extension keeps original content.

for (const key of ['icon', 'title', 'body']) assert.equal(typeof payload[key], 'string');
assert.equal(payload.notification_type, 'mention');
assert.equal(String(payload.notification_id), '1'); // Gson String field

// Model Android N+ receiver inputs with and without a successful local lookup.
function android(detail) {
  return {
    title: payload.title, body: payload.body,
    tapStatusId: detail ? detail.status.id : null,
    actions: detail?.type === 'mention' ?
      ['reply', 'favorite', ...(detail.status.visibility === 'direct' ? [] : ['boost'])] : [],
  };
}
const generic = { title: 'New notification', body: 'Open Fedis to view it.' };
assert.deepEqual(android(null), { ...generic, tapStatusId: null, actions: [] });
assert.deepEqual(android({ type: 'mention', status: { id: '65536', visibility: 'direct' } }),
  { ...generic, tapStatusId: '65536', actions: ['reply', 'favorite'] });
console.log('Web fallback and click, iOS rejection and Android mention fixtures passed.');
