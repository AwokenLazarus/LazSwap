// Loads the swap code (lazswap.wasm, built from taker/) and exposes its one function:
// a JSON request in, a JSON reply out. See taker/src/api.rs for the operations.

export async function loadSwap(source) {
  // `source` is a URL, the module's bytes, or an already compiled WebAssembly.Module.
  let instance;
  if (source instanceof WebAssembly.Module) {
    instance = await WebAssembly.instantiate(source, {});
  } else {
    const bytes = source instanceof ArrayBuffer || ArrayBuffer.isView(source) ? source : await (await fetch(source)).arrayBuffer();
    ({ instance } = await WebAssembly.instantiate(bytes, {}));
  }
  const { memory, lazswap_alloc, lazswap_free, lazswap_call } = instance.exports;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  // Returns the "ok" part of the reply, or throws the error.
  return function call(request) {
    const input = encoder.encode(JSON.stringify(request));
    const ptr = lazswap_alloc(input.length);
    new Uint8Array(memory.buffer, ptr, input.length).set(input);
    const packed = lazswap_call(ptr, input.length);
    lazswap_free(ptr, input.length);
    const outPtr = Number(BigInt.asUintN(64, packed) >> 32n);
    const outLen = Number(BigInt.asUintN(64, packed) & 0xffffffffn);
    const reply = JSON.parse(decoder.decode(new Uint8Array(memory.buffer, outPtr, outLen)));
    lazswap_free(outPtr, outLen);
    if (reply.error !== undefined) throw new Error(reply.error);
    return reply.ok;
  };
}
