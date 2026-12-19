// Trunk's classic worker glue needs explicit initialization. Install the handler
// synchronously so Open isn't lost while the worker's WASM is loading.
importScripts('./inspection-worker.js');

let point;
function fail(error) {
  self.postMessage(JSON.stringify({ Failed: String(error) }));
  self.close();
}
self.onmessageerror = () => fail('Invalid inspection worker request');
self.onunhandledrejection = event => fail(event.reason);
self.onmessage = async ({ data }) => {
  try {
    if (typeof data === 'string') {
      await wasm_bindgen({ module_or_path: './inspection-worker_bg.wasm' });
      point = await wasm_bindgen.open(data);
      data = 0;
    }
    const frame = point.frame(data);
    self.postMessage(frame, [frame.buffer]);
  } catch (error) {
    fail(error);
  }
};
