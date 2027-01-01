/* The open chats. Each has an agent of its own, a connection to it and a thread. The page shows one of them; the others
   go on out of sight.

   Nearly all of the page deals with one conversation, whose state is in variables. They hold the state of one chat, the
   one at hand. To deal with an event of another chat, `inChat` puts that chat's values in them, and afterwards puts back
   what was there. So a function that draws a message need not know in which chat it does. What stands outside the thread
   speaks of the chat on the screen: a chat that is away has its own copies of those places, or a stand-in that keeps
   what is said to it, and what is drawn from variables is drawn only while `isAway()` is false.

   After an `await` the chat at hand is the one on the screen. What a chat began goes on in that chat with `stayHere` or
   `inThisChat`.

   Tested in tests/open-chats.test.cjs, and in Chrome by bench/two-chats. */

/** The chat's name on the server. Null until it is open there. */
let chatId = null;
/** The saved conversation it is, if it is saved. */
let takeId = null;
/** The number of the last line of the conversation that the page has. Null while it has none of the conversation. */
let seen = null;
/** What the server calls the page's line to the chat. The next one takes its place. */
let lineId = null;
/** Whether the page connects the chat again when its line drops. */
let rejoins = true;
/** Whether what comes now was said before the page joined. */
let catchingUp = false;
/** Whether the agent was told to stop and has not stopped yet. "asked" until the server says that it told the agent. */
let stopping = false;
/** What the page says the agent does, and a few words about it. */
let statusWords = ["Starting", "Local session"];
let lastMeter = null;
/** The provider and model its agent works with, and those of its helpers, which are empty when they use the same. */
let modelInUse = null;
let helperInUse = null;
/** The messages that its agent has not taken yet, oldest first: see 11-waiting.js. */
let waiting = [];
/** Ends when the last of the chat's messages is out. */
let sending = Promise.resolve();
/** Ends when the chat is connected, or cannot be. Null when nothing connects it. */
let connecting = null;

/** Places outside the thread that say something of one chat, and that nothing listens to. */
const OWN_PLACES = [
  "thread-caption", "unplugged-meter", "queued-row", "model", "start-model", "orch-live-feed",
  ...["investigator", "scout", "builder", "reviewer"].flatMap((role) => [`role-badge-${role}`, `role-status-${role}`]),
];
const untouchedPlaces = OWN_PLACES.map((id) => [id, ui[id]?.cloneNode(true)]).filter(([, place]) => place);
/** Places that are one for all chats, and must not notice a chat that is away. What is said to them is kept. */
const standIns = (box = { value: "", selectionStart: 0, selectionEnd: 0, scrollTop: 0 }) => ({
  "breadcrumb-view": {},
  "session-config": {},
  "empty-state": { hidden: false },
  prompt: {
    ...box,
    style: {},
    focus() {},
    setSelectionRange(from, to) { Object.assign(this, { selectionStart: from, selectionEnd: to }); },
  },
});
const thePlaces = Object.fromEntries(Object.keys(standIns()).map((id) => [id, ui[id]]));

/** The state of the chat at hand. With `chat`, that one is at hand from now on. */
function chatState(chat) {
  if (chat) {
    ({
      socket, connected, hadSessionConnection, ready, chatId, takeId, seen, lineId, rejoins, catchingUp, stopping, statusWords,
      receiptTracker, firstSent, active, finishing, ended, question, answerLine, linesSent, lastMeter, waiting, sending,
      entries, trimmed, startMissing, olderMessages, openActivity, toolRowMap, swarmChatCardMap, chatMediaTracker,
      activeThreadTitle, timelineFollowing, typingIndicator, streaming, liveFeedInitialized, connecting,
      promptHistoryCursor, promptHistoryDraft, pendingAttachments, ralphState,
      modelInUse, helperInUse, activeOrchestrator, activeEffort, activeFrontierPair, keepRolling, hasPersistentMode, pendingAction,
    } = chat);
    globalThis.recodeChatMediaTracker = chatMediaTracker;
    Object.assign(ui, chat.places);
  }
  return {
    socket, connected, hadSessionConnection, ready, chatId, takeId, seen, lineId, rejoins, catchingUp, stopping, statusWords,
    receiptTracker, firstSent, active, finishing, ended, question, answerLine, linesSent, lastMeter, waiting, sending,
    entries, trimmed, startMissing, olderMessages, openActivity, toolRowMap, swarmChatCardMap, chatMediaTracker,
    activeThreadTitle, timelineFollowing, typingIndicator, streaming, liveFeedInitialized, connecting,
    promptHistoryCursor, promptHistoryDraft, pendingAttachments, ralphState,
    modelInUse, helperInUse, activeOrchestrator, activeEffort, activeFrontierPair, keepRolling, hasPersistentMode, pendingAction,
  };
}

/** The state of a chat that nothing was said in yet. It has the model and the settings of the chat at hand. */
function newState() {
  return {
    socket: undefined, connected: false, hadSessionConnection: false, ready: false, chatId: null, takeId: null, seen: null,
    lineId: null, rejoins: true, catchingUp: false, stopping: false, statusWords: ["Starting", "Local session"],
    receiptTracker: new globalThis.WorkReceipt(), firstSent: false, active: false, finishing: false, ended: false,
    question: null, answerLine: null, linesSent: 0, lastMeter: null, waiting: [], sending: Promise.resolve(),
    entries: 0, trimmed: false, startMissing: false, olderMessages: [], openActivity: null, toolRowMap: new Map(),
    swarmChatCardMap: new Map(), chatMediaTracker: newMediaTracker(),
    activeThreadTitle: "", timelineFollowing: true, typingIndicator: null, streaming: nothingStreaming(),
    liveFeedInitialized: false, connecting: null,
    promptHistoryCursor: -1, promptHistoryDraft: "", pendingAttachments: [], ralphState: noRalphLoop(),
    modelInUse, helperInUse, activeOrchestrator, activeEffort, activeFrontierPair, keepRolling, hasPersistentMode, pendingAction: null,
  };
}

/** The places of a chat that is away: its thread, its copies and the stand-ins. */
function newPlaces(thread) {
  const copies = Object.fromEntries(untouchedPlaces.map(([id, place]) => [id, place.cloneNode(true)]));
  const queued = copies["queued-row"]?.querySelector("#queued");
  return { timeline: thread, ...copies, ...(queued && { queued }), ...standIns() };
}

/** The chat whose state the variables hold. */
let at = {
  ...chatState(),
  places: Object.fromEntries(Object.keys(newPlaces(ui.timeline)).map((id) => [id, ui[id]])),
  unfollow: followThread(ui.timeline),
};
/** The chat on the screen. Between events it is the one at hand. */
let shown = at;
/** All that are open on this page, the newest first. */
let openChats = [at];
/** Beyond this many, chats that rest are let go: they are saved, and open again from the list. */
const MOST_CHATS = 8;

/** Whether the chat at hand is not the one on the screen. */
function isAway() {
  return at !== shown;
}
/** What is known of `chat` now, whether it is at hand or not. */
const stateOf = (chat) => (chat === at ? chatState() : chat);

/** Does `run` with the state of `chat`. */
function inChat(chat, run) {
  if (chat === at) return run();
  const before = at;
  Object.assign(before, chatState());
  chatState(chat);
  at = chat;
  try {
    return run();
  } finally {
    Object.assign(chat, chatState());
    chatState(before);
    at = before;
  }
}

/** `run`, for later: whichever chat is at hand then, it is done in the one that is at hand now. */
function inThisChat(run) {
  const chat = at;
  return (...given) => inChat(chat, () => run(...given));
}

/** For after an `await`: what is given to it is done in the chat that is at hand now. */
function stayHere() {
  return inThisChat((run) => run());
}

/** A chat that has no place on the screen yet. `known` is what is known of it. */
function newChat(known = {}) {
  const thread = shown.places.timeline.cloneNode(false);
  thread.removeAttribute("id");
  thread.hidden = true;
  shown.places.timeline.after(thread);
  const chat = { ...newState(), ...known, places: newPlaces(thread), unfollow: followThread(thread), leftAt: Date.now() };
  document.dispatchEvent(new CustomEvent("recode-thread", { detail: thread }));
  openChats = [chat, ...openChats];
  return chat;
}

/** Takes `chat` off the page. On the server it goes on, and it is in the list of the saved ones. */
function letGo(chat) {
  openChats = openChats.filter((other) => other !== chat);
  const { socket: line, streaming: written } = stateOf(chat);
  if (written.rafId) window.cancelAnimationFrame(written.rafId);
  // Its events are not for this page any more.
  inChat(chat, () => { socket = undefined; });
  line?.close();
  chat.unfollow();
  chat.places.timeline.remove();
  drawOpenChats();
}

/** Lets go of the chats that were on the screen longest ago, as long as nothing would be lost by it. */
function letSomeGo() {
  const over = openChats.length - MOST_CHATS;
  if (over <= 0) return;
  const rests = (chat) =>
    chat !== shown && !chat.active && !chat.question && !chat.waiting.length && !chat.connecting &&
    !chat.places.prompt.value && !chat.pendingAttachments.length && !chat.traces?.length;
  const oldest = openChats.filter(rests).sort((a, b) => a.leftAt - b.leftAt);
  for (const chat of oldest.slice(0, over)) letGo(chat);
}

/** What the reader marked in the thread. The range follows what is written to the thread while it is away. */
function markedInThread() {
  const marking = window.getSelection();
  if (!marking || marking.isCollapsed || !ui.timeline.contains(marking.anchorNode)) return null;
  const range = marking.getRangeAt(0).cloneRange();
  return { range, isBackward: marking.anchorNode === range.endContainer && marking.anchorOffset === range.endOffset };
}

function markAgain({ range, isBackward }) {
  const from = [range.startContainer, range.startOffset];
  const to = [range.endContainer, range.endOffset];
  ui.prompt.blur();
  window.getSelection()?.setBaseAndExtent(...(isBackward ? [...to, ...from] : [...from, ...to]));
}

/** What is at the top of the thread, and how far down the thread it is scrolled. */
function placeInThread() {
  const { left, top, width } = ui.timeline.getBoundingClientRect();
  const found = document.elementFromPoint(left + width / 2, top + 1);
  const first = found && found !== ui.timeline && ui.timeline.contains(found) ? found : null;
  return { top: ui.timeline.scrollTop, first, above: first ? first.getBoundingClientRect().top - top : 0 };
}

/** The same is at the top again, even if what is above it became longer or shorter meanwhile. */
function goToPlace({ top, first, above }) {
  ui.timeline.scrollTop = top;
  if (!first?.isConnected) return;
  const now = first.getBoundingClientRect().top - ui.timeline.getBoundingClientRect().top;
  if (now !== above) ui.timeline.scrollTop += now - above;
}

/** The chat on the screen goes away: keeps what only the screen knows. */
function leaveScreen() {
  flushStreamingNow();
  if (question) question.other = ui["other-value"].value;
  const chat = at;
  const { value, selectionStart, selectionEnd, scrollTop } = ui.prompt;
  chat.view = {
    isInBox: document.activeElement === ui.prompt,
    marked: markedInThread(),
    place: timelineFollowing ? null : placeInThread(),
  };
  chat.traces = globalThis.RecodeComposerContext?.changeTraces([]);
  chat.leftAt = Date.now();
  if (firstSent && !active) chat.wasLeft = true;
  // Its last turn may go on, and grow, where nobody can measure it.
  let row = [...ui.timeline.querySelectorAll(".entry.user:not(.is-waiting)")].at(-1) ?? ui.timeline.firstElementChild;
  for (; row; row = row.nextElementSibling) row.classList.remove("is-measured");
  const hidden = ui["empty-state"].hidden;
  Object.assign(chat.places, standIns({ value, selectionStart, selectionEnd, scrollTop }));
  chat.places["empty-state"].hidden = hidden;
  Object.assign(chat, chatState());
}

/** Counts what the person asked to see. An answer that comes after they asked for something else does not take them there. */
let wanted = 0;

/** Puts `chat` on the screen as the reader left it. No agent notices, and nothing is asked of the server. */
function show(chat) {
  wanted += 1;
  if (chat === shown) return;
  const before = shown;
  leaveScreen();
  const { prompt: box, "empty-state": empty } = chat.places;
  const { places } = chat;
  for (const [id, place] of Object.entries(before.places)) {
    if (place instanceof Element && id !== "timeline" && id !== "queued") place.replaceWith(places[id]);
  }
  before.places.timeline.hidden = true;
  before.places.timeline.removeAttribute("id");
  places.timeline.id = "timeline";
  places.timeline.prepend(thePlaces["empty-state"]);
  // They came in when they were new.
  for (const row of places.timeline.children) row.classList.add("was-here");
  places.timeline.hidden = false;
  Object.assign(places, thePlaces);
  chatState(chat);
  at = shown = chat;
  flushStreamingNow();

  ui["empty-state"].hidden = empty.hidden;
  if (ui.prompt.value !== box.value) ui.prompt.value = box.value;
  const wasInBox = document.activeElement === ui.prompt;
  drawChat();
  scrollIfFollowing(timelineFollowing);
  if (chat.view?.place) goToPlace(chat.view.place);
  ui.prompt.setSelectionRange(box.selectionStart, box.selectionEnd);
  ui.prompt.scrollTop = box.scrollTop;
  if (chat.view?.marked) markAgain(chat.view.marked);
  else if (chat.view?.isInBox || wasInBox) ui.prompt.focus({ preventScroll: true });
  letSomeGo();
}

/** Draws what stands outside the thread for the chat on the screen. */
function drawChat() {
  if (currentView === "session") ui["breadcrumb-view"].textContent = nameAtTop();
  hideAtPalette();
  hideSlashPalette();
  if (dictation) {
    const heard = dictation;
    dictation = null;
    setDictationUi(false);
    heard.abort();
  }
  drawConnection();
  drawQuestion();
  lastReceiptRenderKey = "";
  ui.receipt.hidden = !receiptTracker.last;
  if (receiptTracker.last) renderReceipt(receiptTracker.last);
  else globalThis.RecodeAppCreator?.offerPreview?.(null);
  showMeter(lastMeter ?? {});
  if (modelInUse) syncModelSwitcher(modelInUse.provider, modelInUse.model, availableModels);
  drawModelMix();
  renderOrchestratorUi(activeOrchestrator);
  renderEffortUi();
  renderKeepRollingUi();
  renderRalphUi();
  globalThis.RecodeComposerContext?.changeTraces(at.traces ?? []);
  renderComposerAttachments();
  syncBangShellState();
  syncPromptRows();
  drawOpenChats();
}

/** The headers of a request that opens a chat. The new one gets the settings of the chat that they name. A request that
    names none would open the conversation in the place of another one. */
function openingHeaders() {
  const named = [at, ...openChats].map((chat) => stateOf(chat).chatId).find(Boolean);
  return { ...apiHeaders(true), "x-recode-chat": named ?? "none" };
}

/** Whether nothing was said in `chat`, and nothing is in its box. */
function isUnused(chat) {
  const its = stateOf(chat);
  const isInThread = [...chat.places.timeline.children].some((one) => one !== thePlaces["empty-state"]);
  const isUsed = its.firstSent || its.startMissing || isInThread || its.waiting.length;
  return !isUsed && !chat.places.prompt.value && !its.pendingAttachments.length && !chat.traces?.length;
}

/** What was not sent in `chats`, or not taken by an agent, is in the box of `chat` now, which takes their place. */
function takeUnsent(chat, chats) {
  const { selectionStart, selectionEnd } = chats[0].places.prompt;
  const onTheirWay = (one) => stateOf(one).waiting.filter(({ isMine }) => isMine);
  const words = chats.flatMap((one) => [one.places.prompt.value, ...onTheirWay(one).map(({ typed }) => typed)]);
  const pictures = chats.flatMap((one) => [...stateOf(one).pendingAttachments, ...onTheirWay(one).flatMap(({ images }) => images)]);
  const tracesOf = (one) => (one === shown ? globalThis.RecodeComposerContext?.getPastedTraces() : one.traces) ?? [];
  Object.assign(chat, { traces: chats.flatMap(tracesOf), pendingAttachments: pictures });
  Object.assign(chat.places.prompt, { value: words.filter(Boolean).join("\n\n"), selectionStart, selectionEnd });
}

/** Shows a new chat with the model and the settings of this one. An empty one that is open already will do. */
function startNewChat() {
  switchView("session");
  const now = chatState();
  const settings = ["activeOrchestrator", "activeEffort", "activeFrontierPair", "modelInUse", "helperInUse", "keepRolling"];
  const isAlike = (its) => settings.every((name) => JSON.stringify(its[name]) === JSON.stringify(now[name]));
  const headers = openingHeaders();
  show([shown, ...openChats].find((chat) => isUnused(chat) && isAlike(stateOf(chat))) ?? newChat());
  if (!chatId && !socket && !connecting) joinHere(headers);
  controls();
  ui.prompt.focus();
  return connecting;
}

/** Connects the chat at hand. If it is not open on the server, that opens it first. */
function joinHere(headers = openingHeaders()) {
  return joinBy(chatId ? connectSocket(lineProtocols()) : openHere(headers));
}

/** `work` connects the chat at hand. Its messages wait until that is done. */
function joinBy(work) {
  rejoins = true;
  const mine = work.then(inThisChat(() => {
    if (connecting === mine) connecting = null;
    controls();
  }));
  connecting = mine;
  return mine;
}

/** Opens the chat at hand on the server, with its saved conversation if it has one, and connects it. */
async function openHere(headers) {
  const here = stayHere();
  const where = takeId ? `/api/takes/${encodeURIComponent(takeId)}/resume` : "/api/takes/new";
  const res = await fetch(where, { method: "POST", credentials: "same-origin", headers }).catch(() => null);
  const data = (await res?.json().catch(() => null)) ?? {};
  if (res?.ok && data.chat) {
    return here(() => {
      // It was let go of meanwhile.
      if (!openChats.includes(at)) return;
      chatId = data.chat;
      return connectSocket(lineProtocols());
    });
  }
  const why = data.message || (res ? `The dashboard answered HTTP ${res.status}.` : "The dashboard could not be reached.");
  here(() => {
    loseChat();
    const isGone = data.error === "take_not_found";
    // Nothing was said in it, so nothing of it was saved.
    if (isGone && !firstSent && !activeThreadTitle) {
      takeId = null;
      setStatus("Not started", "Your next message starts the agent");
      return;
    }
    const then = isGone ? "It is not in the project that is open. Open that one, or begin a new chat." : "Your next message tries again.";
    entry("warning", "Could not start this chat", "not started", `${why} ${then}`);
    setStatus("Not started", then);
  });
}

/** A message is to be sent: connects the chat at hand, unless it is connected or that is under way. */
function reachAgent() {
  if (sessionMode === "live" && !connected && !connecting && !joinsAgain() && !ended) joinHere();
}

/** Shows the saved conversation `id`. One that is open on this page is only put on the screen. */
async function resumeTake(id) {
  if (sessionMode !== "live" || !id) return;
  const mine = (wanted += 1);
  const open = openChats.find((chat) => stateOf(chat).takeId === id);
  if (open && !stateOf(open).ended) {
    switchView("session");
    show(open);
    return;
  }
  const here = stayHere();
  const where = `/api/takes/${encodeURIComponent(id)}/resume`;
  const asks = { method: "POST", credentials: "same-origin", headers: openingHeaders() };
  const res = await fetch(where, asks).catch(() => null);
  const data = await res?.json().catch(() => null);
  if (!res?.ok || !data?.chat) {
    const why = data?.message || "The selected conversation could not be loaded.";
    here(() => entry("warning", "Could not load saved session", res ? `HTTP ${res.status}` : "no answer", why));
    return;
  }
  let chat = openChats.find((one) => one !== open && stateOf(one).chatId === data.chat);
  if (!chat) {
    chat = newChat({ chatId: data.chat, takeId: id, wasLeft: true });
    if (open) takeUnsent(chat, [open]);
    void inChat(chat, joinHere);
  }
  if (mine === wanted) {
    const before = shown;
    switchView("session");
    show(chat);
    if (isUnused(before)) letGo(before);
  }
  // It was ended on this page: the one that is open now is in its place.
  if (open && open !== shown) letGo(open);
}
globalThis.recodeResumeTake = (id) => void resumeTake(id);

/** Another project is open. The server closed all chats but the one that was opened last, where a new conversation began.
    The page shows that one, with what was not sent in the others. */
globalThis.recodeForgetOtherChats = () => {
  if (sessionMode !== "live") return;
  const old = [shown, ...openChats.filter((chat) => chat !== shown)];
  const chat = newChat();
  if (old.some((one) => stateOf(one).waiting.some(isOnItsWay))) {
    const why = "Another project was opened before the page was told that the agent took it. It is in the box: check before you send it again.";
    showMagicToast("Message not confirmed", why, "");
  }
  takeUnsent(chat, old);
  show(chat);
  for (const one of old) letGo(one);
  void joinBy(connectSocket(lineProtocols()));
  controls();
};

/** Another conversation is in the chat at hand now, the saved one `id` or a new one. The page gets it as if it came new,
    unless it asked for that itself: then the answer brings it. */
async function takeOther(id) {
  const here = stayHere();
  const line = socket;
  const hasIt = () => id !== null && takeId === id;
  if (!hasIt()) await Promise.resolve(pendingAction).catch(() => {});
  here(() => {
    if (socket !== line || hasIt()) return;
    void joinHere();
    line.close();
  });
}

/** Forks the chat at hand. What is sent meanwhile goes to the copy. */
function forkHere(row, note) {
  pendingAction = forkThread(row, note).finally(inThisChat(() => { pendingAction = null; }));
  return pendingAction;
}
