import {
  add,
  drop_count,
  greet,
  isInitialized,
  panic_async,
  panic_sync,
} from 'test-wasm-lib/base64';
import { expectPanics } from './panic-assertions.mjs';

try {
  if (!isInitialized()) {
    throw new Error('expected isInitialized() === true on main thread');
  }
  const r1 = add(2, 3);
  const r2 = greet('World');
  await expectPanics({ add, drop_count, panic_async, panic_sync });

  const workerResult = await new Promise((resolve, reject) => {
    const worker = new SharedWorker(new URL('./worker.js', import.meta.url), {
      type: 'module',
    });
    worker.addEventListener('error', (err) => {
      reject(new Error(err.message || 'SharedWorker error'));
    });
    worker.port.addEventListener('message', (event) => resolve(event.data));
    worker.port.start();
    worker.port.postMessage('run');
  });

  if (!workerResult.ok) {
    throw new Error(workerResult.error || 'SharedWorker check failed');
  }

  document.getElementById('result').textContent =
    r1 === 5 && r2 === 'Hello, World!'
      ? 'WASM_BODGE_TEST_PASSED'
      : 'FAILED: ' + r1 + ', ' + r2;
} catch (e) {
  document.getElementById('result').textContent = 'ERROR: ' + e.message;
}
