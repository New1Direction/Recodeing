/* Builds all of Recodeing-chan, as lists for the graphics card. booth.js starts this file as a worker, so that the
   page stays free meanwhile. Where there are no workers, the page does it itself with `boothChanWhole`. */
(function () {
  "use strict";
  const self = globalThis;
  const isWorker = typeof self.importScripts === "function";
  if (isWorker) {
    self.window = self; // where these put their things
    self.importScripts("booth-chan-shapes.js", "booth-chan-head.js", "booth-chan-body.js");
  }
  const { boothChanHead: head, boothChanBody: body } = self;
  if (!head || !body) return;

  function whole() {
    const mesh = body.start(1);
    [...head.steps, ...body.steps].forEach((step) => step(mesh));
    const { place, normal, paint, blend, joints, weights, order } = mesh.out;
    return {
      place: new Float32Array(place),
      normal: new Float32Array(normal),
      marks: new Float32Array(paint.flatMap((p, i) => [p, blend[i]])),
      joints: new Float32Array(joints),
      weights: new Float32Array(weights),
      order: new Uint16Array(order),
    };
  }

  if (!isWorker) {
    self.boothChanWhole = whole;
    return;
  }
  const parts = whole();
  self.postMessage(
    parts,
    Object.values(parts).map((list) => list.buffer),
  );
  self.close();
})();
