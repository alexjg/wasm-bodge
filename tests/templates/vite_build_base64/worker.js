import {
  add,
  drop_count,
  greet,
  isInitialized,
  panic_async,
  panic_sync,
} from 'test-wasm-lib/base64';
import { expectPanics } from './panic-assertions.mjs';

self.addEventListener('connect', (event) => {
  const port = event.ports[0];
  port.addEventListener('message', async () => {
    try {
      if (!isInitialized()) {
        throw new Error('expected isInitialized() === true in SharedWorker');
      }
      const r1 = add(2, 3);
      const r2 = greet('SharedWorker');
      await expectPanics({ add, drop_count, panic_async, panic_sync });
      port.postMessage({ ok: r1 === 5 && r2 === 'Hello, SharedWorker!' });
    } catch (e) {
      port.postMessage({ ok: false, error: e.message });
    }
  });
  port.start();
});
