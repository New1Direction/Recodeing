/* The phone's keys. They light up under the pointer and give when they are pressed, and what you dial stands on the
   screen. Nobody ever answers: the line is out of the wall, and that is all the network a command gets. */
(function () {
  "use strict";
  const { booth, boothMath, boothModels, boothSound } = window;
  if (!booth || !boothMath || !boothModels) return;

  const { state, canvas } = booth;
  const { smooth } = boothMath;
  const { KEYPAD } = boothModels;
  const sound = boothSound || { play() {} };
  const NAMES = "123456789*0#";
  const LENS = 1.96; // screen heights that a meter takes up, seen from a meter away
  const SMALLEST = 13; // px: a key that looks smaller than this can't be meant
  const MOST = 10; // digits that fit on the screen
  const A_NUMBER = 3; // digits
  const GIVES_UP = 1200; // ms after the last key
  const SAYS = 2800; // ms, and for so long it says why
  const PRESS = 260; // ms until a key is back up
  const LIGHT = { near: 0.16, pressed: 1.1 };

  let call = { key: -1, digits: "", at: -1e6, isOver: true };
  let near = -1; // the key under the pointer

  const placeOf = (key) => [KEYPAD.x + ((key % 3) - 1) * KEYPAD.across, KEYPAD.y - Math.floor(key / 3) * KEYPAD.down];

  /** The key at a point of the screen, in CSS pixels, or -1. */
  function at({ x, y }) {
    const { from, along } = booth.ray(x, y);
    const reach = (KEYPAD.z - from[2]) / along[2];
    if (reach <= 0 || from[2] < KEYPAD.z || (KEYPAD.wide * LENS * canvas.clientHeight) / reach < SMALLEST) return -1;
    const column = Math.round((from[0] + along[0] * reach - KEYPAD.x) / KEYPAD.across) + 1;
    const row = Math.round((KEYPAD.y - from[1] - along[1] * reach) / KEYPAD.down);
    return column >= 0 && column < 3 && row >= 0 && row < 4 ? row * 3 + column : -1;
  }

  /** The pointer is on this key now. Says whether that is new. */
  function hover(key) {
    const isNew = key !== near;
    near = key;
    return isNew;
  }

  const isDialing = (now) => now - call.at < GIVES_UP;

  /** Presses a key. Its digit counts unless the phone is only being answered. */
  function press(key, now, isCall) {
    const digits = isCall ? ((isDialing(now) ? call.digits : "") + NAMES[key]).slice(-MOST) : "";
    call = { key, digits, at: now, isOver: !isCall };
    sound.play(`key ${key}`);
  }

  /** Moves the keys, once per frame. Says whether the phone has just given up on a number. */
  function follow(now) {
    const sunk = 1 - smooth(0.3, 1, (now - call.at) / PRESS);
    const key = sunk > 0 ? call.key : near;
    state.key = key < 0 ? [0, 0, 0, 0] : [...placeOf(key), sunk, Math.max(LIGHT.near, sunk * LIGHT.pressed)];
    if (call.isOver || isDialing(now)) return false;
    call = { ...call, isOver: true };
    return call.digits.length >= A_NUMBER;
  }

  /** What the phone's screen has to show because of them, or null. */
  function lines(now) {
    if (!call.digits) return null;
    if (isDialing(now)) return ["", call.digits];
    const isTried = call.digits.length >= A_NUMBER && now - call.at < GIVES_UP + SAYS;
    return isTried ? ["", ["no network", "#ff8d73"]] : null;
  }

  window.boothKeys = { at, hover, press, follow, lines, isDialing };
})();
