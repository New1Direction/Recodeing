/* What is printed in the booth: the sign, the keys, the notice and the phone's screen. Each one is an
   ordinary canvas, and booth.js lays it on the model. */
(function () {
  "use strict";
  const doc = window.document;
  const models = window.boothModels;
  if (!doc || typeof doc.createElement !== "function" || !models) return;

  const { DECALS, SHEET } = models;
  const WORDS = { width: 1024, height: 1280 };
  const SCREEN = { width: 512, height: 304, booths: 3 };
  const DISPLAY = '"Booth", "Space Grotesk", sans-serif';
  const CODE = 'ui-monospace, "SF Mono", Menlo, Consolas, monospace';
  const KEY = 64; // how wide one phone key is on the sheet
  const NOTICE = [
    "Commands write only in",
    "the project and the",
    "temp folder.",
    "",
    "The line is not",
    "connected.",
    "",
    "If the booth can't close,",
    "nothing runs.",
  ];

  function blank(width, height) {
    const canvas = doc.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    return canvas;
  }
  const sheet = blank(SHEET, SHEET);
  const screen = blank(SCREEN.width, SCREEN.height * SCREEN.booths); // the phones' screens, one under the other
  const words = blank(WORDS.width, WORDS.height); // the writing in the mist: booth-mist.js draws on it

  function centered(c, text, [x, y, w, h], font, color, down = 0.5) {
    c.textAlign = "center";
    c.fillStyle = color;
    c.font = font;
    c.fillText(text, x + w / 2, y + h * down);
  }

  function drawSigns(c) {
    const [, , width, height] = DECALS.sign;
    c.fillStyle = "#030505";
    c.fillRect(0, 0, width, height);
    c.fillRect(...DECALS.other);
    c.font = `118px ${DISPLAY}`;
    c.textAlign = "left";
    const left = (width - c.measureText("recodeing").width) / 2;
    c.fillStyle = "#f3f7f5";
    c.fillText("recode", left, height * 0.47);
    c.fillStyle = "#4fe39b";
    c.fillText("ing", left + c.measureText("recode").width, height * 0.47);
    centered(c, "checks afterwards", DECALS.other, `104px ${DISPLAY}`, "#ff8d73", 0.47);
  }

  function drawKeys(c) {
    const [x, y] = DECALS.keys;
    c.textAlign = "center";
    c.fillStyle = "#101312";
    c.font = `600 40px ${DISPLAY}`;
    [..."123456789*0#"].forEach((key, i) => c.fillText(key, x + (i + 0.5) * KEY, y + (key === "*" ? 42 : 33)));
  }

  function drawNotice(c) {
    const [x, y, w, h] = DECALS.notice;
    c.fillStyle = "#7f8680";
    c.fillRect(x, y, w, h);
    centered(c, "In this booth", [x, y, w, 88], `600 34px ${DISPLAY}`, "#121514");
    c.textAlign = "left";
    c.font = `17px ${DISPLAY}`;
    NOTICE.forEach((line, i) => c.fillText(line, x + 24, y + 92 + i * 27));
  }

  /* The directories under the shelf: what the agent can reach from here. */
  function drawSpines(c) {
    [
      [DECALS.models, "Models", "#4fe39b"],
      [DECALS.editors, "Editors", "#e9efec"],
      [DECALS.tasks, "Failing tests", "#e9efec"],
    ].forEach(([[x, y, w, h], title, color]) => {
      c.fillStyle = "#0b0e0d";
      c.fillRect(x, y, w, h);
      c.fillStyle = color;
      c.fillRect(x + 22, y + 20, 6, h - 40);
      c.textAlign = "left";
      c.font = `64px ${DISPLAY}`;
      c.fillText(title, x + 48, y + h * 0.5);
    });
  }

  /** Writes on the edge of the roof: the limit as a flag, or words like those on the other booths. */
  let ceiling = "--max-cost 0.10";
  function limit(text = ceiling) {
    const c = sheet.getContext("2d");
    const font = text.startsWith("--") ? `600 88px ${CODE}` : `104px ${DISPLAY}`;
    ceiling = text;
    c.fillStyle = "#030505";
    c.fillRect(...DECALS.limit);
    c.textBaseline = "middle";
    centered(c, text, DECALS.limit, font, "#4fe39b", 0.48);
    sheet.stale = true;
  }

  /** Draws the sheet that the model takes its printed parts from. */
  function drawSheet() {
    const c = sheet.getContext("2d");
    c.clearRect(0, 0, SHEET, SHEET);
    c.textBaseline = "middle";
    drawSigns(c);
    drawKeys(c);
    drawNotice(c);
    drawSpines(c);
    limit();
  }

  /* `shown` remembers what is on each screen, so that the same thing is not drawn twice. */
  let shown = [];
  const isNew = (key, seat) => {
    if (shown[seat] === key) return false;
    shown = Object.assign([...shown], { [seat]: key });
    screen.stale = true;
    return true;
  };

  /** Puts lines of text on a phone's screen. A line is a string, or [string, color]. `seat` is the booth, from 0. */
  function write(lines, { size = 30, seat = 0, back = "#0a3a26" } = {}) {
    if (!isNew(JSON.stringify([lines, size, back]), seat)) return;
    const c = screen.getContext("2d");
    const top = seat * SCREEN.height;
    c.fillStyle = back;
    c.fillRect(0, top, SCREEN.width, SCREEN.height);
    c.font = `600 ${size}px ${CODE}`;
    c.textAlign = "left";
    c.textBaseline = "top";
    lines.forEach((line, i) => {
      const [text, color] = Array.isArray(line) ? line : [line, "#b9ffdc"];
      c.fillStyle = color;
      c.fillText(text, 26, top + 24 + i * size * 1.36);
    });
  }

  /** Puts a picture on the phone's screen, such as the recording's still. `key` names it. */
  function paint(image, key) {
    if (isNew(key, 0)) screen.getContext("2d").drawImage(image, 0, 0, SCREEN.width, SCREEN.height);
  }

  /** The type of the signs, for whoever has to wait until it has loaded. */
  const font = `40px ${DISPLAY}`;
  window.boothPrints = { sheet, screen, words, drawSheet, limit, write, paint, font };
})();
