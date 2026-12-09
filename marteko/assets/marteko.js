// Marteko browser bridge.
//
// Loads the app's WebAssembly, gives it the few functions it needs, and
// applies the command buffer that Rust sends after each event. Rust and this
// file share one command format: see `marteko/src/dom/ops.rs`.
//
// Usage in a page:
//   <script src="/marteko.js" data-wasm="/app.wasm" defer> (and a closing script tag)
"use strict";
(() => {
  const script = document.currentScript;
  const WASM_URL = (script && script.dataset.wasm) || "/app.wasm";
  const TEST_MODE = !!(script && script.hasAttribute("data-test"));
  const devReload = () => !!document.getElementById("marteko-dev-reload");
  const reloadKey = () => "marteko:reload:" + location.pathname + location.search + location.hash;
  const SVG_NS = "http://www.w3.org/2000/svg";
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  /** Every node Marteko created, by id. */
  const nodes = new Map();
  const streams = new Map();
  const timers = new Map();
  let exports = null;
  let applying = false;
  /** The app has pages with their own address, so it wants to hear about links. */
  let hasPages = false;
  /** What index.html is called. `marteko build` gives every page its own title. */
  const site = document.documentElement.dataset.site || document.title;
  const queued = [];

  // ------------------------------------------------------------------
  // Strings across the boundary
  // ------------------------------------------------------------------

  const mem = () => exports.memory.buffer;
  const readString = (ptr, len) => decoder.decode(new Uint8Array(mem(), ptr, len));

  /** Copies a string into WebAssembly memory. Rust frees it. */
  function writeString(text) {
    const bytes = encoder.encode(text);
    const ptr = exports.marteko_alloc(bytes.length);
    new Uint8Array(mem()).set(bytes, ptr); // read the buffer *after* alloc: it may have grown
    return [ptr, bytes.length];
  }

  /** For return values: 4 bytes of length, then the text. 0 means "nothing". */
  function writePrefixed(text) {
    if (text === null || text === undefined) return 0;
    const bytes = encoder.encode(text);
    const ptr = exports.marteko_alloc(bytes.length + 4);
    new DataView(mem()).setUint32(ptr, bytes.length, true);
    new Uint8Array(mem()).set(bytes, ptr + 4);
    return ptr;
  }

  // ------------------------------------------------------------------
  // Applying commands
  // ------------------------------------------------------------------

  function remember(node, id) {
    node.__marteko = id;
    nodes.set(id, node);
    return node;
  }

  /** Forgets a removed node and everything inside it. */
  function forget(root) {
    const stack = [root];
    while (stack.length) {
      const node = stack.pop();
      if (node.__marteko !== undefined) nodes.delete(node.__marteko);
      for (const child of node.childNodes) stack.push(child);
    }
  }

  /** Applies a command buffer. `words` is a Uint32Array, `strings` a Uint8Array. */
  function applyOps(words, strings) {
    let i = 0;
    const word = () => words[i++];
    const str = () => {
      const offset = words[i++];
      const length = words[i++];
      return decoder.decode(strings.subarray(offset, offset + length));
    };
    const node = () => nodes.get(words[i++]);
    const calls = [];

    applying = true;
    try {
      while (i < words.length) {
        switch (word()) {
          case 1: { const id = word(); remember(document.createElement(str()), id); break; }
          case 2: { const id = word(); remember(document.createTextNode(str()), id); break; }
          case 3: { const id = word(); remember(document.createComment(""), id); break; }
          case 4: { const n = node(); const name = str(); n.setAttribute(name, str()); break; }
          case 5: { const n = node(); n.removeAttribute(str()); break; }
          case 6: { const n = node(); n.data = str(); break; }
          case 7: { const parent = node(); parent.appendChild(node()); break; }
          case 8: { const child = node(); const ref = node(); ref.parentNode.insertBefore(child, ref); break; }
          case 9: { const n = node(); n.remove(); forget(n); break; }
          case 10: { const n = node(); const type = str(); listen(n, type, word()); break; }
          case 11: {
            const n = node(); const name = str(); const value = str();
            // Do not reset an input's value to what it already is: that would
            // move the cursor to the end while the user types.
            if (n[name] !== value) n[name] = value;
            break;
          }
          case 12: { const n = node(); const name = str(); n[name] = word() !== 0; break; }
          case 13: { const n = node(); const name = str(); n.classList.toggle(name, word() !== 0); break; }
          case 14: {
            const n = node(); const prop = str(); const value = str();
            if (value === "") n.style.removeProperty(prop); else n.style.setProperty(prop, value);
            break;
          }
          case 15: {
            // Method calls (focus, showModal...) run after all other commands,
            // when the element is really on the page.
            const n = node(); const method = str();
            calls.push([n, method]);
            break;
          }
          case 16: {
            const selector = str(); const count = word();
            const children = [];
            for (let k = 0; k < count; k++) children.push(node());
            const root = document.querySelector(selector);
            if (!root) { console.error(`Marteko: no element matches "${selector}"`); break; }
            root.replaceChildren(...children);
            break;
          }
          case 17: { const id = word(); remember(document.createElementNS(SVG_NS, str()), id); break; }
          case 18: {
            const name = str(); const value = str();
            if (value === "") document.documentElement.removeAttribute(name);
            else document.documentElement.setAttribute(name, value);
            break;
          }
          default:
            throw new Error("Marteko: unknown command " + words[i - 1] + " at " + (i - 1));
        }
      }
    } finally {
      applying = false;
    }
    for (const [n, method] of calls) {
      try {
        if (!n) continue;
        // One Marteko extra: scroll a container to its bottom (chats, logs).
        if (method === "scrollToBottom") n.scrollTop = n.scrollHeight;
        else if (typeof n[method] === "function") n[method]();
      } catch (e) { console.warn("Marteko:", method, e); }
    }
    // Events that fired while we were changing the DOM (focus, blur) run now.
    if (queued.length) {
      const work = queued.splice(0);
      queueMicrotask(() => work.forEach((run) => run()));
    }
  }

  // ------------------------------------------------------------------
  // Events
  // ------------------------------------------------------------------

  function listen(element, type, handler) {
    element.addEventListener(type, (event) => {
      if (type === "submit") event.preventDefault();
      const run = () => {
        if (dispatch(handler, element, event)) event.preventDefault();
      };
      if (applying) queued.push(run);
      else run();
    });
  }

  function dispatch(handler, element, event) {
    const value = typeof element.value === "string" ? element.value : "";
    // While an input method (for example for Japanese) is composing, Enter
    // confirms a word; it must not send the message.
    const key = event.isComposing ? "" : event.key || "";
    const [valuePtr, valueLen] = writeString(value);
    const [keyPtr, keyLen] = writeString(key);
    const flags =
      (element.checked ? 1 : 0) |
      (event.shiftKey ? 2 : 0) |
      (event.ctrlKey || event.metaKey ? 4 : 0) |
      (event.altKey ? 8 : 0) |
      (event.target === element ? 16 : 0);
    return exports.marteko_dispatch(
      handler, valuePtr, valueLen, keyPtr, keyLen,
      element.scrollTop || 0, element.clientHeight || 0, element.scrollHeight || 0, flags,
    ) === 1;
  }

  // ------------------------------------------------------------------
  // The functions Rust imports
  // ------------------------------------------------------------------

  const imports = {
    marteko: {
      flush(wordsPtr, wordCount, bytesPtr, byteCount) {
        applyOps(new Uint32Array(mem(), wordsPtr, wordCount), new Uint8Array(mem(), bytesPtr, byteCount));
      },
      log(level, ptr, len) {
        const text = readString(ptr, len);
        (level === 2 ? console.error : level === 1 ? console.warn : console.log)(text);
      },
      fetch(id, mPtr, mLen, uPtr, uLen, bPtr, bLen, hasBody) {
        const method = readString(mPtr, mLen);
        const url = readString(uPtr, uLen);
        const init = { method };
        if (hasBody) {
          init.body = readString(bPtr, bLen);
          init.headers = { "Content-Type": "application/json" };
        }
        window.fetch(url, init)
          .then(async (res) => [res.status, await res.text()], () => [0, ""])
          .then(([status, text]) => {
            const [ptr, len] = writeString(text);
            exports.marteko_fetch_done(id, status, ptr, len);
          });
      },
      sse_open(id, uPtr, uLen) {
        const source = new EventSource(readString(uPtr, uLen));
        source.onmessage = (event) => {
          const [ptr, len] = writeString(event.data);
          exports.marteko_stream_message(id, ptr, len);
        };
        streams.set(id, source);
      },
      sse_close(id) {
        streams.get(id)?.close();
        streams.delete(id);
      },
      set_timeout(id, ms) {
        timers.set(id, setTimeout(() => {
          timers.delete(id);
          exports.marteko_timer_fired(id);
        }, ms));
      },
      clear_timeout(id) {
        clearTimeout(timers.get(id));
        timers.delete(id);
      },
      storage_get(kPtr, kLen) {
        try { return writePrefixed(localStorage.getItem(readString(kPtr, kLen))); } catch { return 0; }
      },
      storage_set(kPtr, kLen, vPtr, vLen) {
        try { localStorage.setItem(readString(kPtr, kLen), readString(vPtr, vLen)); } catch { /* private mode */ }
      },
      initial_data() {
        const el = document.getElementById("marteko-data");
        return el ? writePrefixed(el.textContent) : 0;
      },
      reload_enabled() {
        return devReload() ? 1 : 0;
      },
      take_reload_state() {
        if (!devReload()) return 0;
        try {
          const key = reloadKey();
          const snapshot = sessionStorage.getItem(key);
          sessionStorage.removeItem(key);
          return writePrefixed(snapshot);
        } catch { return 0; }
      },
      save_reload_state(ptr, len) {
        if (!devReload()) return;
        try { sessionStorage.setItem(reloadKey(), readString(ptr, len)); } catch { /* storage unavailable */ }
      },
      location_hash() {
        return writePrefixed(location.hash);
      },
      set_hash(ptr, len) {
        location.hash = readString(ptr, len);
      },
      location_path() {
        hasPages = true;
        return writePrefixed(location.pathname);
      },
      set_title(ptr, len) {
        const title = readString(ptr, len);
        document.title = title && title !== site ? `${title} | ${site}` : site;
      },
      timezone_offset() {
        return -new Date().getTimezoneOffset();
      },
      now() {
        return Date.now();
      },
    },
  };

  // ------------------------------------------------------------------
  // Pages with their own address
  // ------------------------------------------------------------------

  /** Shows the page at this address. False: the app does not have it. */
  function go(path) {
    const [ptr, len] = writeString(path);
    return exports.marteko_go(ptr, len) === 1;
  }

  /** A link to another page of the app shows it at once, without loading anything. */
  function followLink(event) {
    if (event.defaultPrevented || event.button !== 0) return;
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    const link = event.target.closest && event.target.closest("a[href]");
    if (!link || link.hasAttribute("download") || (link.target && link.target !== "_self")) return;
    const url = new URL(link.href, location.href);
    if (url.origin !== location.origin) return;
    // A place on this page: the browser knows how.
    if (url.pathname === location.pathname && url.hash) return;
    if (!go(url.pathname)) return;
    event.preventDefault();
    if (url.href !== location.href) history.pushState(null, "", url.href);
    const place = url.hash && document.getElementById(decodeURIComponent(url.hash.slice(1)));
    if (place) place.scrollIntoView();
    else window.scrollTo(0, 0);
    // Who uses a keyboard or a screen reader starts at the new page, not behind the old link.
    const main = document.querySelector("#app main");
    if (main) {
      main.tabIndex = -1;
      main.focus({ preventScroll: true });
    }
  }

  // ------------------------------------------------------------------
  // Start
  // ------------------------------------------------------------------

  function showError(message) {
    console.error(message);
    const box = document.createElement("div");
    box.className = "mk-boot-error";
    box.textContent = message;
    document.body.appendChild(box);
  }

  async function start() {
    let result = null;
    try {
      if (WebAssembly.instantiateStreaming) {
        try {
          result = await WebAssembly.instantiateStreaming(fetch(WASM_URL), imports);
        } catch { /* wrong content type or missing file: try the slow way below */ }
      }
      if (!result) {
        const res = await fetch(WASM_URL);
        if (!res.ok) throw new Error(`${res.status}: ${await res.text()}`);
        result = await WebAssembly.instantiate(await res.arrayBuffer(), imports);
      }
    } catch (error) {
      showError(`Marteko could not load ${WASM_URL}. ${error.message}`);
      return;
    }
    exports = result.instance.exports;
    if (devReload()) {
      window.addEventListener("marteko:dev-reload", () => exports.marteko_dev_snapshot?.());
    }
    window.addEventListener("hashchange", () => {
      const [ptr, len] = writeString(location.hash);
      exports.marteko_hash_changed(ptr, len);
    });
    exports.marteko_main();
    if (hasPages) {
      document.addEventListener("click", followLink);
      window.addEventListener("popstate", () => {
        if (!go(location.pathname)) location.reload();
      });
    }
    document.documentElement.dataset.marteko = "ready";
  }

  // For debugging in the browser console, and for Marteko's own tests.
  window.__marteko = {
    nodes,
    applyOps,
    attach(fakeExports) { exports = fakeExports; },
  };

  if (!TEST_MODE) {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
    else start();
  }
})();
