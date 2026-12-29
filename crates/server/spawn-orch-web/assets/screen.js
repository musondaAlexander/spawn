// A computer's screen: decodes the pictures with the browser's own video
// decoder and sends back what the viewer does with mouse and keyboard.
"use strict";

(() => {
  const stage = document.querySelector("[data-screen]");
  if (!stage) return;
  const get = (id) => document.getElementById(id);
  const canvas = get("canvas");
  const picture = get("picture");
  const pointer = get("pointer");
  const control = get("control");
  const monitor = get("monitor");
  const name = stage.dataset.name;
  const context = canvas.getContext("2d", { alpha: false, desynchronized: true });

  let socket;
  let decoder;
  let codec = "";
  let over = false;
  let at = { x: 0, y: 0, visible: false };

  function state(words, kind) {
    get("screen-state").textContent = words;
    get("screen-state").className = `state ${kind}`;
  }

  // In front of the picture: what is happening while there is none.
  function curtain(title, text, again) {
    get("curtain-title").textContent = title;
    get("curtain-text").textContent = text;
    get("again").hidden = !again;
    get("curtain").hidden = false;
  }

  function send(message) {
    if (socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message));
  }

  function finish(title, text) {
    if (over) return;
    over = true;
    for (const id of ["which", "hands", "large", "end", "screen-help", "pointer"]) get(id).hidden = true;
    if (document.fullscreenElement) document.exitFullscreen();
    control.checked = false;
    state("Ended", "off");
    curtain(title, text, true);
    if (decoder && decoder.state !== "closed") decoder.close();
    socket.close();
    get("again").focus();
  }

  // ---- pictures -----------------------------------------------------------

  function draw(frame) {
    if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
      canvas.width = frame.displayWidth;
      canvas.height = frame.displayHeight;
    }
    context.drawImage(frame, 0, 0);
    const seq = frame.timestamp;
    frame.close();
    if (over) return;
    // The computer sends the next one only when it hears this.
    send({ shown: seq });
    if (canvas.hidden) {
      canvas.hidden = false;
      get("curtain").hidden = true;
      if (control.checked) canvas.focus();
    }
  }

  // The codec's name is in the stream: three bytes after the start of the
  // sequence parameters (type 7).
  function codecOf(bytes) {
    for (let i = 0; i + 6 < bytes.length; i += 1) {
      if (bytes[i] === 0 && bytes[i + 1] === 0 && bytes[i + 2] === 1 && (bytes[i + 3] & 31) === 7) {
        const hex = Array.from(bytes.subarray(i + 4, i + 7), (byte) => byte.toString(16).padStart(2, "0"));
        return `avc1.${hex.join("")}`;
      }
    }
    return "";
  }

  function show(buffer) {
    const bytes = new Uint8Array(buffer);
    const whole = bytes[0] === 1;
    const seq = new DataView(buffer).getUint32(1, true);
    const data = bytes.subarray(5);
    if (whole) {
      const found = codecOf(data);
      if (found && (found !== codec || decoder.state !== "configured")) {
        codec = found;
        decoder.configure({
          codec,
          optimizeForLatency: true,
          colorSpace: { primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false },
        });
      }
    }
    if (decoder.state !== "configured") return;
    decoder.decode(new EncodedVideoChunk({ type: whole ? "key" : "delta", timestamp: seq, data }));
  }

  // Where the picture is on the page: it keeps its shape inside the canvas.
  function box() {
    const area = canvas.getBoundingClientRect();
    const scale = Math.min(area.width / canvas.width, area.height / canvas.height);
    const width = canvas.width * scale;
    const height = canvas.height * scale;
    return { left: area.left + (area.width - width) / 2, top: area.top + (area.height - height) / 2, width, height };
  }

  // The computer's own pointer, while the viewer only looks.
  function point() {
    const show_it = at.visible && !control.checked && !canvas.hidden && !over;
    pointer.toggleAttribute("hidden", !show_it);
    if (!show_it) return;
    const area = box();
    const home = picture.getBoundingClientRect();
    const x = area.left - home.left + (at.x / 65535) * area.width;
    const y = area.top - home.top + (at.y / 65535) * area.height;
    pointer.style.transform = `translate(${x}px, ${y}px)`;
  }
  new ResizeObserver(point).observe(picture);

  // ---- messages -----------------------------------------------------------

  let count;
  const heard = {
    asking({ seconds }) {
      const until = Date.now() + seconds * 1000;
      state("Asking", "busy");
      const tick = () => {
        const left = Math.max(0, Math.round((until - Date.now()) / 1000));
        curtain(`Asking the person at ${name}`, `Their screen shows a question from you. They have ${left} seconds to allow it.`);
      };
      tick();
      count = setInterval(tick, 1000);
    },
    allowed({ control: allowed }) {
      clearInterval(count);
      state(allowed ? "Live" : "Live, looking only", "live");
      curtain("They allowed it", "The picture is on its way.");
      get("hands").hidden = !allowed;
      control.checked = allowed;
      get("screen-help").hidden = !allowed;
      get("large").hidden = !document.fullscreenEnabled;
      get("end").hidden = false;
    },
    monitors({ count: all, shown }) {
      get("which").hidden = all < 2;
      monitor.replaceChildren(...Array.from({ length: all }, (_, index) => new Option(String(index + 1), String(index))));
      monitor.value = String(shown);
    },
    pointer(now) {
      at = now;
      point();
    },
    over({ title, text }) {
      finish(title, text);
    },
  };

  function start() {
    if (!("VideoDecoder" in window)) {
      state("Not possible", "bad");
      curtain("This browser cannot show it", "Open the dashboard in a current Microsoft Edge, Google Chrome or Firefox.");
      return;
    }
    decoder = new VideoDecoder({
      output: draw,
      error: () => finish("The picture could not be shown", "This browser could not decode the video. Ask again, or try Microsoft Edge."),
    });
    socket = new WebSocket(`ws://${location.host}${stage.dataset.screen}`);
    socket.binaryType = "arraybuffer";
    socket.onmessage = (event) => {
      if (over) return;
      if (typeof event.data !== "string") {
        show(event.data);
        return;
      }
      for (const [kind, value] of Object.entries(JSON.parse(event.data))) heard[kind]?.(value);
    };
    socket.onclose = () => {
      clearInterval(count);
      finish("The connection ended", "Spawn Control does not answer. Check that it runs, then ask again.");
    };
  }

  // ---- mouse --------------------------------------------------------------

  const using = () => control.checked && !over && !canvas.hidden;
  const inside = (part) => Math.max(0, Math.min(65535, Math.round(part * 65535)));

  let moved = null;
  function move(event) {
    const area = box();
    const waiting = moved !== null;
    moved = [inside((event.clientX - area.left) / area.width), inside((event.clientY - area.top) / area.height)];
    if (!waiting) requestAnimationFrame(flush);
  }
  // Sent before every click, so that a click is where the pointer is.
  function flush() {
    if (moved) send({ move: moved });
    moved = null;
  }

  const buttons = ["left", "middle", "right"];
  canvas.addEventListener("pointermove", (event) => { if (using()) move(event); });
  canvas.addEventListener("pointerdown", (event) => {
    if (!using() || !buttons[event.button]) return;
    canvas.focus();
    // Not prevented: that would also cancel the mouse events below.
    canvas.setPointerCapture(event.pointerId);
  });
  // Mouse events for the buttons: a second button while one is held down
  // makes no pointer event.
  for (const [kind, down] of [["mousedown", true], ["mouseup", false]]) {
    canvas.addEventListener(kind, (event) => {
      if (!using() || !buttons[event.button]) return;
      event.preventDefault();
      move(event);
      flush();
      send({ press: [buttons[event.button], down] });
    });
  }
  canvas.addEventListener("contextmenu", (event) => event.preventDefault());
  canvas.addEventListener("wheel", (event) => {
    if (!using()) return;
    event.preventDefault();
    // A notch is 100 pixels, three lines or one page here, and 120 there.
    const unit = [1.2, 40, 120][event.deltaMode];
    const turn = (delta) => Math.max(-1200, Math.min(1200, Math.round(delta * unit)));
    if (event.deltaX || event.deltaY) send({ wheel: [turn(event.deltaX), -turn(event.deltaY)] });
  }, { passive: false });

  // ---- keyboard -----------------------------------------------------------

  // Characters are sent as such, so both sides may have other keyboards.
  // Everything else is a key that goes down and up.
  function key(event, down) {
    if (!using() || event.isComposing || event.key === "Dead" || event.key === "Process") return;
    event.preventDefault();
    if (event.key === "Home" && event.ctrlKey && event.altKey) {
      send("let_go");
      control.focus();
      return;
    }
    const other = event.getModifierState("AltGraph");
    const character = Array.from(event.key).length === 1 && event.key !== " ";
    if (character && (other || !(event.ctrlKey || event.altKey || event.metaKey))) {
      if (!down) return;
      // AltGr counts as Ctrl and Alt over there, which would be a shortcut.
      if (other) send("let_go");
      send({ text: event.key });
      return;
    }
    if (event.keyCode > 0 && event.keyCode < 255) send({ key: [event.keyCode, down] });
  }
  canvas.addEventListener("keydown", (event) => key(event, true));
  canvas.addEventListener("keyup", (event) => key(event, false));

  // Nothing stays held down when the viewer looks away.
  const let_go = () => { if (!over && socket) send("let_go"); };
  canvas.addEventListener("blur", let_go);
  window.addEventListener("blur", let_go);

  // ---- the bar ------------------------------------------------------------

  control.addEventListener("change", () => {
    let_go();
    get("screen-help").hidden = !control.checked;
    point();
  });
  monitor.addEventListener("change", () => send({ monitor: Number(monitor.value) }));
  get("again").addEventListener("click", () => location.reload());
  get("large").addEventListener("click", async () => {
    await picture.requestFullscreen();
    // Alt+Tab and the Windows key go to the computer too, where possible.
    if (navigator.keyboard?.lock) await navigator.keyboard.lock().catch(() => {});
    canvas.focus();
  });

  start();
})();
